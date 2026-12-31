//! Live Project Agent Bot RPC handlers (`project.bot.*` mutations, session control,
//! live approvals, obligations, familiarization, recovery, and host lease orchestration).

mod main_chat_material;
use main_chat_material::{desktop_original, needs_desktop_original, queue_material_complete};
mod vault_approval;
pub(crate) use vault_approval::explicit_vault_choice;

use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    BotProfile, FamiliarizeKind, LeaseStatus, SubmitInputRequest, execute_recovery_restore,
    execute_recovery_retain, get_session_projected, inspect_recovery, is_valid_workspace_id,
    now_iso, occupied_recovery_view, parse_iso_ms,
};
use peer_runtime::{goal_facts::TuiGoalProjector, session_host::LocalPermissionDecision};
use peer_store::{
    ApprovalDecision, ApprovalState, ApprovalStore, ConversationStore, GoalStore, PolicyStore,
    StoreError,
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

fn ok_fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

fn session_id_from_answer(answer_to: &str) -> &str {
    let Some(rest) = answer_to.strip_prefix("card:question:") else {
        return "";
    };
    let Some((seg, _)) = rest.split_once(':') else {
        return "";
    };
    if matches!(seg, "" | "reply" | "objective") {
        ""
    } else {
        seg
    }
}

fn is_plan_approval(record: &Value) -> bool {
    record["kind"].as_str() == Some("plan_approval")
        || record["capabilityId"].as_str() == Some("goal.plan")
        || record["approvalId"]
            .as_str()
            .is_some_and(|id| id.starts_with("plan:"))
}

fn resolve_worker_selection(ctx: &ServerContext, workspace_id: &str) -> Value {
    ctx.project_host
        .host()
        .resolve_bot_model_selection(workspace_id, "session_worker", None, None, None, false)
        .map(|s| s.selection)
        .unwrap_or_else(|_| json!({}))
}

pub(crate) fn ensure_lease_for_mutation(
    ctx: &ServerContext,
    workspace_id: &str,
) -> Result<(), Value> {
    if !ctx.project_host.is_enabled() {
        return Err(ok_fail("HOST_OFFLINE"));
    }
    let host = ctx.project_host.host();
    if host.holds_lease(workspace_id) {
        return Ok(());
    }
    match host.ensure_lease(workspace_id) {
        Ok(LeaseStatus::Acquired { .. }) => {
            ctx.project_host.set_recovery_ready(workspace_id);
            Ok(())
        }
        Ok(LeaseStatus::HeldByOther(_)) => Err(ok_fail("LEASE_HELD_BY_OTHER")),
        Err(err) => Err(ok_fail(err.code)),
    }
}

fn promote_and_spawn_workers(ctx: &ServerContext, workspace_id: &str) {
    let host = ctx.project_host.host();
    if ctx.project_host.is_enabled()
        && host.holds_lease(workspace_id)
        && let Ok(promoted) = host.supervisor().promote_queued(workspace_id, true)
    {
        for psid in promoted.start {
            ctx.project_host.spawn_worker_session(workspace_id, &psid);
        }
    }
}

fn check_policy_stamp_for_approval(data_home: &Path, record: &Value) -> Result<bool, StoreError> {
    let Some(stored_rev) = record.get("policyRevision").and_then(Value::as_str) else {
        return Ok(true);
    };
    if !stored_rev.starts_with("bot:") && stored_rev != "legacy" {
        return Ok(true);
    }
    let Some(ws_id) = record.get("workspaceId").and_then(Value::as_str) else {
        return Ok(true);
    };
    let policy = PolicyStore::new(data_home).read_existing(ws_id)?;
    let expected = format!(
        "bot:{}:{}:{}",
        policy.workspace_id, policy.conversation_id, policy.revision
    );
    Ok(stored_rev == expected)
}

// The scope is stored on the request; the grant principal may instead be the
// current host-owned ancestor conversation, just as in the desktop image gate.
fn image_grant_conversation(data_home: &Path, row: &Value, at: &str) -> Option<String> {
    let conversation = row["conversationId"].as_str();
    let Some(plan_id) = row["planId"].as_str() else {
        return conversation.map(str::to_owned);
    };
    let workspace = row["workspaceId"].as_str()?;
    let goals = GoalStore::new(data_home);
    let projector = TuiGoalProjector::new(at).ok()?;
    let plan = goals.read(plan_id, &projector, None).ok()?.facts;
    if plan["inheritanceStopped"] != false {
        return None;
    }
    let origin = &plan["delegationOrigin"];
    if origin.is_null() {
        return conversation
            .filter(|c| plan["conversationId"] == *c)
            .map(str::to_owned);
    }
    let session = row["sessionId"].as_str()?;
    if origin["workspaceId"] != workspace
        || origin["sessionId"] != session
        || conversation.is_some_and(|c| plan["conversationId"] != c)
    {
        return None;
    }
    let mut parent = origin["parentConversationId"].as_str()?.to_owned();
    for _ in 0..4 {
        let selection = goals
            .active_by_conversation(&parent, &projector, None)
            .ok()?;
        let Some(ancestor) = selection.snapshot else {
            return Some(parent);
        };
        let origin = &ancestor.facts["delegationOrigin"];
        if origin.is_null() {
            return Some(parent);
        }
        if ancestor.facts["inheritanceStopped"] != false || origin["workspaceId"] != workspace {
            return None;
        }
        parent = origin["parentConversationId"].as_str()?.to_owned();
    }
    None
}

fn approval_terminal_state(state: &str) -> bool {
    matches!(state, "approved" | "denied" | "expired" | "cancelled")
}

// The worker mirror can observe the same drift and expire the request
// between the RPC read and the compare-and-set. Report only durable state.
fn expire_drifted_approval(store: &ApprovalStore, row: &Value) -> Option<Value> {
    match store.decide(
        row,
        ApprovalState::Expired,
        ApprovalDecision::Policy,
        &now_iso(),
        Some("permission_policy_changed"),
        None,
    ) {
        Ok(saved) => Some(saved),
        Err(_) => store
            .find_project_approval(row["workspaceId"].as_str()?, row["approvalId"].as_str()?)
            .ok()?
            .filter(|latest| approval_terminal_state(latest["state"].as_str().unwrap_or(""))),
    }
}

fn find_approval(data_home: &Path, workspace_id: &str, approval_id: &str) -> Option<Value> {
    ApprovalStore::new(data_home)
        .find_project_approval(workspace_id, approval_id)
        .ok()
        .flatten()
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn build_recovery_session_inventory(ctx: &ServerContext, workspace_id: &str) -> Vec<Value> {
    let host = ctx.project_host.host();
    host.supervisor()
        .list_workspace_plans(workspace_id)
        .into_iter()
        .filter_map(|plan| {
            let sid = plan["delegationOrigin"]["sessionId"].as_str()?.to_owned();
            let title = plan["title"].as_str().unwrap_or("").to_owned();
            let phase = plan["delegationOrigin"]["phase"].as_str().unwrap_or("");
            let plan_status = plan["status"].as_str().unwrap_or("");
            let has_worktree = plan["deliveryBinding"]["worktreePath"]
                .as_str()
                .is_some_and(|s| !s.is_empty());
            let accepted = plan["resultAcceptance"]["acceptedAt"]
                .as_str()
                .is_some_and(|s| !s.is_empty());
            let is_terminal = matches!(plan_status, "completed" | "failed" | "cancelled")
                || matches!(phase, "cancelled" | "completed" | "failed" | "superseded");
            let terminal = is_terminal && !has_worktree && (plan_status != "completed" || accepted);
            let safe = matches!(plan_status, "completed" | "cancelled") && terminal;
            Some(json!({
                "sessionId": sid,
                "title": title,
                "terminal": terminal,
                "safe": safe,
                "retainedForRecovery": plan["delegationOrigin"]["retainedForRecovery"] == true,
            }))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. project.bot.hostConfigure
// ---------------------------------------------------------------------------

pub async fn handle_host_configure(
    ctx: &crate::server::ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    ctx.project_host
        .configure(params)
        .await
        .map_err(RpcError::invalid_params)
}

// ---------------------------------------------------------------------------
// 2. project.bot.hostStatus
// ---------------------------------------------------------------------------

pub fn handle_host_status(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let ws = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Ok(ctx.project_host.status(ws))
}

pub fn handle_ensure_global(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    if !params.is_null() && !params.as_object().is_some_and(|params| params.is_empty()) {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    match ctx.project_host.host().ensure_global_bot() {
        Ok(result) => {
            if result.created {
                ctx.project_host
                    .emit_changed(vec![result.workspace_id.clone()]);
            }
            Ok(
                json!({ "ok": true, "workspaceId": result.workspace_id, "profile": result.profile, "created": result.created }),
            )
        }
        Err(error) => Ok(ok_fail(error.code)),
    }
}

pub fn handle_new_conversation(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let Some(workspace) = params["workspaceId"]
        .as_str()
        .filter(|id| is_valid_workspace_id(id))
    else {
        return Ok(ok_fail("INVALID_WORKSPACE"));
    };
    if params["separateThread"] == true {
        // A caller expecting an independent transcript must not reset the live L.
        return Ok(ok_fail("UPGRADE_REQUIRED"));
    }
    match ctx.project_host.host().new_conversation(workspace) {
        Ok(result) => {
            if result.created {
                ctx.project_host.emit_changed(vec![workspace.to_owned()]);
                ctx.project_host.emit_conversation_changed(workspace, None);
            }
            let mut reply = json!(result);
            reply["ok"] = json!(true);
            Ok(reply)
        }
        Err(error) => Ok(ok_fail(error.code)),
    }
}

fn conversation_runtime_error(error: peer_project_agent::ProjectError) -> Value {
    let mut response = json!({"ok":false,"code":error.code,"message":error.detail});
    if error.code == "CONVERSATION_RUNTIME_LOCKED"
        && let Ok(Value::Object(detail)) = serde_json::from_str(&error.detail)
    {
        response
            .as_object_mut()
            .expect("runtime error object")
            .extend(detail);
    }
    response
}

pub(crate) fn binding_guard(
    ctx: &ServerContext,
    params: &Value,
    binding: &peer_protocol::runtime_harness::RuntimeBinding,
) -> Result<Option<peer_store::ModelConfigTransaction>, &'static str> {
    let Some(key) = binding
        .model
        .as_deref()
        .filter(|_| binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer)
    else {
        return Ok(None);
    };
    let sel = serde_json::from_value::<peer_contract::params::ProviderSelection>(
        params["selection"].clone(),
    )
    .map_err(|_| "CONDITIONAL_EDIT_REQUIRED")?;
    peer_runtime::model_config::crud::binding_guard(
        &ctx.config.data_home,
        ctx.edit_scope,
        &sel.group_id,
        &sel.id,
        &sel.expected,
        key,
    )
    .map(Some)
}

pub fn handle_set_conversation_runtime(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let conversation_id = match params.get("conversationId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(id.trim()),
        _ => return Ok(ok_fail("INVALID_INPUT")),
    };
    let Some(raw_binding) = params.get("runtimeBinding") else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    let Ok(binding) = serde_json::from_value::<peer_protocol::runtime_harness::RuntimeBinding>(
        raw_binding.clone(),
    ) else {
        return Ok(ok_fail("invalid_runtime_binding"));
    };
    if let Err(code) = binding.validate() {
        return Ok(ok_fail(code));
    }
    let guard = match binding_guard(ctx, &params, &binding) {
        Ok(guard) => guard,
        Err(code) => return Ok(ok_fail(code)),
    };
    let result = ctx
        .project_host
        .host()
        .set_direct_thread_runtime(workspace_id, conversation_id, &binding)
        .unwrap_or_else(conversation_runtime_error);
    drop(guard);
    if result["ok"] == true {
        let host = ctx.project_host.host();
        host.runner().reset_circuit_breaker_for(workspace_id);
        ctx.project_host
            .on_conversation_runtime_changed(workspace_id);
        ctx.project_host
            .emit_conversation_changed(workspace_id, None);
        ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    }
    Ok(result)
}

pub fn handle_conversation_handoff_preview(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Ok(request) =
        serde_json::from_value::<peer_project_agent::ConversationHandoffRequest>(params)
    else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    Ok(ctx
        .project_host
        .host()
        .preview_conversation_handoff(&request)
        .unwrap_or_else(conversation_runtime_error))
}

pub fn handle_conversation_handoff_commit(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Ok(request) =
        serde_json::from_value::<peer_project_agent::ConversationHandoffRequest>(params)
    else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    let result = ctx
        .project_host
        .host()
        .commit_conversation_handoff(&request)
        .unwrap_or_else(conversation_runtime_error);
    if result["ok"] == true {
        ctx.project_host
            .emit_conversation_changed(&request.workspace_id, None);
        ctx.project_host
            .emit_changed(vec![request.workspace_id.clone()]);
    }
    Ok(result)
}

pub fn handle_global_preferences(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.project_host.host().data_home();
    match peer_project_agent::global_bot_preferences(home) {
        Ok(pref) => Ok(
            json!({ "ok": true, "visible": pref.visible, "pinned": pref.pinned, "revision": pref.revision }),
        ),
        Err(error) => Ok(ok_fail(error.code)),
    }
}

pub async fn handle_update_global_preferences(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Ok(patch) = serde_json::from_value::<peer_project_agent::GlobalBotPreferencesPatch>(params)
    else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    let home = ctx.project_host.host().data_home();
    match peer_project_agent::update_global_bot_preferences(home, patch) {
        Ok(pref) => {
            if !pref.visible {
                for workspace in ctx.project_host.host().profiles().list_workspace_ids() {
                    if ctx
                        .project_host
                        .host()
                        .profiles()
                        .read(&workspace)
                        .is_some_and(|profile| profile.is_global())
                    {
                        ctx.project_host.revoke_group_member(&workspace).await;
                    }
                }
            }
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ProjectBotGlobalPreferencesChanged>(
                    peer_contract::common::GlobalBotPreferences {
                        ok: true,
                        visible: pref.visible,
                        pinned: pref.pinned,
                        revision: Some(peer_contract::events::WireRevision::Digest(
                            pref.revision.clone(),
                        )),
                    },
                )
                .await;
            Ok(
                json!({ "ok": true, "visible": pref.visible, "pinned": pref.pinned, "revision": pref.revision }),
            )
        }
        Err(error) => Ok(ok_fail(error.code)),
    }
}

// ---------------------------------------------------------------------------
// 3. project.bot.create
// ---------------------------------------------------------------------------

pub async fn handle_create(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let host = ctx.project_host.host();
    let managed = params.get("managed").and_then(Value::as_bool) == Some(true);
    let display_name = params
        .get("displayName")
        .or_else(|| params.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let managed_creation = if params["kind"] == "managed" {
        let Some(display_name) = display_name else {
            return Ok(ok_fail("INVALID_NAME"));
        };
        let root = params["managedRoot"].as_str().map(Path::new);
        match host.create_managed_bot(root, display_name) {
            Ok(res) if res["ok"] == true => Some(res),
            Ok(res) => return Ok(res),
            Err(error) => return Ok(ok_fail(error.code)),
        }
    } else {
        None
    };
    let workspace_id = if let Some(result) = &managed_creation {
        result["workspaceId"]
            .as_str()
            .expect("created workspace")
            .to_owned()
    } else if let Some(ws) = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !is_valid_workspace_id(ws) {
            return Ok(ok_fail("INVALID_WORKSPACE"));
        }
        if let Some(ws_path) = params
            .get("workspacePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && host.registry().get(ws).ok().flatten().is_none()
        {
            match host.registry().register(ws_path, None) {
                Ok(entry) => entry.workspace_id,
                Err(err) => return Ok(ok_fail(err.code)),
            }
        } else {
            ws.to_owned()
        }
    } else if let Some(ws_path) = params
        .get("workspacePath")
        .or_else(|| params.get("folderPath"))
        .or_else(|| params.get("path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match host.registry().register(ws_path, None) {
            Ok(entry) => entry.workspace_id,
            Err(err) => return Ok(ok_fail(err.code)),
        }
    } else {
        return Ok(ok_fail("INVALID_INPUT"));
    };

    let profile = if let Some(result) = &managed_creation {
        result["profile"].clone()
    } else {
        match host.ensure_bot(&workspace_id, managed, display_name) {
            Ok((profile, created)) => {
                if created
                    && let Err(code) = crate::project_bot::register_new_folder_bot(
                        &ctx.config.data_home,
                        &workspace_id,
                        profile.agent_conversation_id.as_deref().unwrap_or_default(),
                    )
                {
                    return Ok(ok_fail(code));
                }
                json!(profile)
            }
            Err(err) => return Ok(ok_fail(err.code)),
        }
    };

    if ctx.project_host.is_enabled() {
        let _ = host.ensure_lease(&workspace_id);
        ctx.project_host.set_recovery_ready(&workspace_id);
    }

    let start_fam = params
        .get("startFamiliarize")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let familiarize = if start_fam {
        let sel = resolve_worker_selection(ctx, &workspace_id);
        match host.start_familiarize(&workspace_id, sel) {
            Ok(fam) => {
                if let FamiliarizeKind::Research {
                    session_id: Some(_),
                } = fam.kind
                {
                    promote_and_spawn_workers(ctx, &workspace_id);
                }
                match &fam.kind {
                    FamiliarizeKind::Skipped => {
                        Some(json!({ "ok": true, "kind": "skipped", "reused": true }))
                    }
                    FamiliarizeKind::Blank => Some(json!({
                        "ok": true,
                        "kind": "blank",
                        "reused": fam.reused,
                    })),
                    FamiliarizeKind::Research { session_id } => Some(json!({
                        "ok": true,
                        "kind": "research",
                        "reused": fam.reused,
                        "sessionId": session_id,
                    })),
                }
            }
            Err(err) => Some(ok_fail(err.code)),
        }
    } else {
        None
    };

    ctx.project_host.emit_changed(vec![workspace_id.clone()]);
    if ctx.project_host.is_enabled() {
        ctx.project_host.wake_workspace(&workspace_id);
    }

    let mut result = json!({
        "ok": true,
        "workspaceId": workspace_id,
        "profile": profile,
        "familiarize": familiarize,
    });
    if let Some(creation) = managed_creation {
        result["path"] = creation["path"].clone();
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// 4. project.bot.delete
// ---------------------------------------------------------------------------

pub async fn handle_delete(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let phase = params
        .get("phase")
        .and_then(Value::as_str)
        .unwrap_or("prepare");
    let host = ctx.project_host.host();

    if host.is_protected_global_bot(workspace_id) {
        return Ok(ok_fail(peer_project_agent::BUILTIN_GLOBAL_BOT_PROTECTED));
    }
    if phase == "finalize" {
        let folder_removed = params
            .get("folderRemoved")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let cleanup_error = params.get("cleanupError").and_then(Value::as_str);
        match host.delete_bot_finalize_cleanup(workspace_id, folder_removed, cleanup_error) {
            Ok(res) => {
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                return Ok(res);
            }
            Err(err) => return Ok(ok_fail(err.code)),
        }
    }

    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_WORKSPACE"));
    }
    let Some(profile) = host.profiles().read(workspace_id) else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    if profile.status == "archived" && profile.deletion_cleanup.is_none() {
        return Ok(json!({ "ok": true, "profile": profile, "reused": true }));
    }
    let confirm_managed = params.get("confirmManaged").and_then(Value::as_bool) == Some(true);
    if profile.managed && !confirm_managed {
        return Ok(ok_fail("CONFIRM_REQUIRED"));
    }

    // Quiesce running work, archive profile first so heartbeat cannot re-acquire lease,
    // then cancel non-terminal sessions and release lease.
    ctx.project_host.quiesce_workspace(workspace_id).await;
    let prep = match host.delete_bot_prepare(workspace_id, confirm_managed) {
        Ok(res) => res,
        Err(err) => return Ok(ok_fail(err.code)),
    };
    if host.holds_lease(workspace_id) {
        let _ = host
            .supervisor()
            .cancel_workspace_sessions(workspace_id, "bot_deleted", true);
        let _ = host.release_lease(workspace_id);
    }
    if prep["archived"] == true || prep["ok"] == true {
        ctx.project_host.revoke_group_member(workspace_id).await;
        ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    }
    Ok(prep)
}

// ---------------------------------------------------------------------------
// 4b. project.bot.rebindFolder
// ---------------------------------------------------------------------------

pub async fn handle_rebind_folder(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_WORKSPACE"));
    }

    let host = ctx.project_host.host();
    if host.is_protected_global_bot(workspace_id) {
        return Ok(ok_fail(peer_project_agent::BUILTIN_GLOBAL_BOT_PROTECTED));
    }
    let Some(mut profile) = host.profiles().read(workspace_id) else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    if !profile.is_active() {
        return Ok(ok_fail("ARCHIVED"));
    }

    let raw_path = params
        .get("workspacePath")
        .or_else(|| params.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut norm = raw_path;
    while norm.len() > 1 && (norm.ends_with('/') || norm.ends_with('\\')) {
        norm = &norm[..norm.len() - 1];
    }
    if norm.is_empty() {
        return Ok(ok_fail("INVALID_PATH"));
    }
    if let Err(error) = host.registry().check_project_path(Path::new(norm)) {
        return Ok(ok_fail(error.code));
    }
    if !Path::new(norm).is_dir() {
        return Ok(ok_fail("FOLDER_NOT_FOUND"));
    }

    let existing = match host.registry().get(workspace_id) {
        Ok(Some(entry)) => entry,
        Ok(None) => return Ok(ok_fail("NOT_FOUND")),
        Err(err) => return Ok(ok_fail(err.code)),
    };

    let real = std::fs::canonicalize(norm)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| norm.to_owned());

    match host.registry().find_by_path(norm) {
        Ok(Some(other)) if other.workspace_id != workspace_id => {
            return Ok(ok_fail("PATH_TAKEN"));
        }
        Ok(_) => {}
        Err(err) => return Ok(ok_fail(err.code)),
    }

    if existing.path == norm && existing.real_path == real {
        return Ok(json!({
            "ok": true,
            "workspaceId": workspace_id,
            "path": existing.path,
            "previousPath": existing.path,
            "pathExists": true,
            "unchanged": true,
            "profile": profile,
        }));
    }

    ctx.project_host.quiesce_workspace(workspace_id).await;

    let updated_entry = match host.registry().update_path(workspace_id, norm) {
        Ok(Some(entry)) => entry,
        Ok(None) => return Ok(ok_fail("NOT_FOUND")),
        Err(err) => return Ok(ok_fail(err.code)),
    };

    if profile.managed {
        profile.managed = false;
        profile = match host.profiles().save(profile) {
            Ok(saved) => saved,
            Err(err) => return Ok(ok_fail(err.code)),
        };
    }

    if let Some(conv_id) = profile.agent_conversation_id.as_deref() {
        let _ = ConversationStore::new(&ctx.config.data_home)
            .update_workspace_path(conv_id, &updated_entry.path);
    }

    ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);

    Ok(json!({
        "ok": true,
        "workspaceId": workspace_id,
        "path": updated_entry.path,
        "previousPath": existing.path,
        "pathExists": true,
        "unchanged": false,
        "profile": profile,
    }))
}

// ---------------------------------------------------------------------------
// 5. project.bot.submitInput
// ---------------------------------------------------------------------------

fn submit_input_error_code(code: &'static str) -> &'static str {
    match code {
        "RUNTIME_ATTACHMENT_UNSUPPORTED"
        | "runtime_attachment_unsupported"
        | "CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED" => "RUNTIME_ATTACHMENT_UNSUPPORTED",
        "CONFIG_READ_FAILED"
        | "EMPTY_INPUT"
        | "INPUT_TOO_LARGE"
        | "INVALID_INPUT_ID"
        | "INVALID_INPUT"
        | "INPUT_THREAD_CONFLICT"
        | "input_runtime_conflict"
        | "runtime_scope_mismatch"
        | "RUNTIME_BINDING_REJECTED"
        | "RUNTIME_ADMISSION_BLOCKED"
        | "invalid_runtime_binding"
        | "NOT_FOUND"
        | "WORKSPACE_NOT_FOUND"
        | "ATTACHMENT_LIMIT"
        | "ATTACHMENT_EMPTY"
        | "ATTACHMENT_TOO_LARGE"
        | peer_contract::delivery_receipt::QUEUE_ATTACHMENT_UNAVAILABLE
        | peer_contract::delivery_receipt::QUEUE_QUOTE_UNAVAILABLE
        | peer_contract::delivery_receipt::FOLDER_UNAVAILABLE
        | peer_contract::delivery_receipt::FOLDER_MAIN_ONLY
        | "PATH_DENIED"
        | "INVALID_ATTACHMENT"
        | "INVALID_RESOURCE_FEEDBACK"
        | "INTERACTIVE_FEEDBACK_UNAVAILABLE" => code,
        other
            if other.starts_with("CONVERSATION_")
                || other.starts_with("HANDOFF_")
                || other.starts_with("RESOURCE_FEEDBACK_")
                || other.starts_with("MATTER_")
                || other.starts_with("BROWSER_") =>
        {
            other
        }
        _ => "INPUT_SUBMISSION_FAILED",
    }
}

pub fn handle_handoff_card(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let Ok(request) = serde_json::from_value::<peer_protocol::handoff::HandoffCardRequest>(params)
    else {
        return Ok(
            json!({"ok":false,"handled":false,"status":"rejected","reason":"INVALID_INPUT"}),
        );
    };
    if !is_valid_workspace_id(&request.workspace_id) || !is_valid_workspace_id(&request.session_id)
    {
        return Ok(
            json!({"ok":false,"handled":false,"status":"rejected","reason":"INVALID_INPUT"}),
        );
    }
    let result = ctx.project_host.host().act_handoff_card(&request);
    if result["status"] == "repairing"
        && result["replayed"] != true
        && result["promoted"] == true
        && ctx
            .project_host
            .host()
            .supervisor()
            .find_plan_by_session(&request.workspace_id, &request.session_id)
            .is_some_and(|plan| plan["delegationOrigin"]["phase"] == "running")
    {
        ctx.project_host
            .spawn_worker_session(&request.workspace_id, &request.session_id);
    }
    ctx.project_host
        .emit_conversation_changed(&request.workspace_id, None);
    ctx.project_host.emit_changed(vec![request.workspace_id]);
    Ok(result)
}

pub fn handle_submit_input(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    if params["answerTo"]
        .as_str()
        .is_some_and(peer_project_agent::input_queue::is_handoff_answer)
    {
        return Ok(
            json!({"ok":false,"handled":false,"status":"rejected","reason":"HANDOFF_ACTION_REQUIRED","code":"HANDOFF_ACTION_REQUIRED"}),
        );
    }
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    if let Some(id) = params["conversationId"].as_str()
        && (params["matterId"].is_string()
            || crate::project_bot_read::is_physical_matter(ctx, workspace_id, id))
    {
        return Ok(ok_fail("UPGRADE_REQUIRED"));
    }
    let runtime_override = match params.get("runtimeOverride") {
        None => None,
        Some(value) => {
            match serde_json::from_value::<peer_protocol::runtime_harness::RuntimeBinding>(
                value.clone(),
            ) {
                Ok(binding) => {
                    if let Err(code) = binding.validate() {
                        return Ok(ok_fail(code));
                    }
                    Some(binding)
                }
                Err(_) => return Ok(ok_fail("invalid_runtime_binding")),
            }
        }
    };
    let host = ctx.project_host.host();
    match host.profiles().read_strict(workspace_id) {
        Ok(Some(profile)) if profile.is_active() => {
            if params.get("registrationId").is_some()
                && (!ctx.input_negotiated() || profile.registration_id.is_none()
                    || params["registrationId"].as_str() != profile.registration_id.as_deref())
            {
                return Ok(ok_fail("UPGRADE_REQUIRED"));
            }
        }
        Ok(_) => return Ok(ok_fail("NOT_FOUND")),
        Err(error) => return Ok(ok_fail(error.code)),
    }

    let input_id = params
        .get("inputId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let surface = params
        .get("surface")
        .and_then(Value::as_str)
        .unwrap_or("desktop");
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let answer_to = params
        .get("answerTo")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let anchor_refs = string_vec(params.get("anchorRefs"));
    let quote_refs = string_vec(params.get("quoteRefs"));
    let raw_task_refs = string_vec(params.get("taskRefs"));
    let mut task_refs = Vec::new();
    let mut seen_task_refs = std::collections::HashSet::new();
    for sid in raw_task_refs {
        let trimmed = sid.trim();
        if trimmed.is_empty() || !seen_task_refs.insert(trimmed.to_owned()) {
            continue;
        }
        if host
            .supervisor()
            .find_plan_by_session(workspace_id, trimmed)
            .is_some()
        {
            task_refs.push(trimmed.to_owned());
            if task_refs.len() >= 5 {
                break;
            }
        }
    }
    let attachment_refs = string_vec(params.get("attachmentRefs"));
    let requires_original = !quote_refs.is_empty() || needs_desktop_original(surface, &params);
    let original = if requires_original
        && params.get("matterId").is_none()
        && anchor_refs.is_empty()
        && task_refs.is_empty()
        && attachment_refs.is_empty()
    {
        desktop_original(ctx, &params)?
    } else {
        None
    };
    let attachments = if let Some(material) = &original {
        let logical = params["conversationId"]
            .as_str()
            .ok_or_else(|| RpcError::invalid_params("INVALID_INPUT"))?;
        match host.prepare_desktop_original(workspace_id, logical, material) {
            Ok(items) => items,
            Err(e) => return main_chat_material::unavailable(ctx, &params, e.code),
        }
    } else {
        let raw_attachments = params
            .get("attachments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut attachments = Vec::with_capacity(raw_attachments.len());
        for item in raw_attachments {
            match crate::project_attachments_rpc::resolve_incoming_attachment(
                ctx,
                workspace_id,
                Some(surface),
                item,
            ) {
                Ok(hydrated) => attachments.push(hydrated),
                Err(
                    code @ (peer_contract::delivery_receipt::FOLDER_UNAVAILABLE
                    | peer_contract::delivery_receipt::FOLDER_MAIN_ONLY),
                ) => {
                    return Ok(json!({"ok":false,"inputId":input_id,"code":code}));
                }
                Err(code) => {
                    return Ok(json!({
                        "ok": false,
                        "code": submit_input_error_code(code),
                        "message": code,
                    }));
                }
            }
        }
        attachments
    };
    let matter_id = match params.get("matterId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if !id.is_empty() => Some(id.as_str()),
        _ => return Ok(ok_fail("INVALID_INPUT")),
    };
    // ADR 175 §3: `project.bot.submitInput` exclusively targets the hosting Bot's
    // logical main chat `L`. Direct worker follow-up routes through `worker.delivery.send`.
    // Validate `runRef` when supplied for context without injecting into `task_refs`
    // (which previously triggered `UPGRADE_REQUIRED` in `vnext/input.rs:53-59`).
    if let Some(run) = params.get("runRef").filter(|run| !run.is_null()) {
        let Some((id, session, epoch)) = matter_id
            .zip(run["sessionId"].as_str())
            .zip(run["followUpEpoch"].as_u64())
            .map(|((id, session), epoch)| (id, session, epoch))
            .filter(|(id, _, _)| run["matterId"] == *id)
        else {
            return Ok(ok_fail("INVALID_INPUT"));
        };
        if peer_project_agent::matter::MatterService::new(host.data_home())
            .admits_run_context(workspace_id, id, session, epoch)
            .is_err()
        {
            return Ok(ok_fail("MATTER_RUN_UNAVAILABLE"));
        }
    }
    let is_browser_attach = params.get("browserSelection").is_some()
        || input_id.starts_with(peer_protocol::browser::ATTACH_INPUT_PREFIX);
    if is_browser_attach {
        if !ctx.daemon_runtime() {
            return Ok(ok_fail("DAEMON_NOT_EXECUTION_HOST"));
        }
        let Ok(binding) = serde_json::from_value::<peer_protocol::browser::BrowserTurnSelection>(
            params["browserSelection"].clone(),
        ) else {
            return Ok(ok_fail("BROWSER_SELECTION_REQUIRED"));
        };
        let selection = binding.selection_id.as_str();
        let conversation = binding.conversation_id.as_str();
        if surface != "tui"
            || matter_id.is_some()
            || !params["conversationId"].is_null()
            || answer_to.is_some()
            || input_id != peer_protocol::browser::attach_input_id(selection)
            || !host
                .profiles()
                .read(workspace_id)
                .is_some_and(|p| p.agent_conversation_id.as_deref() == Some(conversation))
        {
            return Ok(ok_fail("BROWSER_ATTACH_SCOPE_CHANGED"));
        }
        let owner = peer_browser::managed::Owner {
            bot: workspace_id.into(),
            conversation: conversation.into(),
            target_key: "page".into(),
        };
        if !ctx.project_host.is_enabled() || !host.holds_lease(workspace_id) {
            return Ok(ok_fail("DAEMON_NOT_EXECUTION_HOST"));
        }
        if peer_runtime::providers::browser::control::assign_input(
            &ctx.config.data_home,
            &owner,
            selection,
            binding.connection_generation,
        )
        .is_err()
        {
            return Ok(ok_fail("BROWSER_ATTACH_SELECTION_EXPIRED"));
        }
    }
    let conversation_id = match params.get("conversationId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if matter_id.is_none() && is_valid_workspace_id(id) => {
            Some(id.as_str())
        }
        _ => return Ok(ok_fail("INVALID_INPUT")),
    };
    // ADR 175 single-source anti-reordering gate: when MainChat already has an
    // active foreground turn in progress, atomically divert ordinary user inputs
    // into `v11 worker_deliveries` (`排队消息` tray) instead of writing a premature
    // `排队中` user bubble into `timeline_outbox`.
    if matter_id.is_none()
        && answer_to.is_none()
        && !is_browser_attach
        && runtime_override.is_none()
        && anchor_refs.is_empty()
        && task_refs.is_empty()
        && attachment_refs.is_empty()
        && (!requires_original || original.is_some())
        && (!text.trim().is_empty() || !attachments.is_empty())
    {
        let target_conv_id = conversation_id
            .map(str::to_owned)
            .or_else(|| {
                host.profiles()
                    .read(workspace_id)
                    .and_then(|p| host.logical_main(&p).ok().or(p.agent_conversation_id))
            })
            .unwrap_or_else(|| workspace_id.to_owned());
        let hint_active = ctx
            .project_host
            .is_main_chat_turn_active(workspace_id, Some(&target_conv_id));
        {
            let actor = peer_store::matter::v10::actor_for(host.data_home())
                .map_err(|_| RpcError::internal_error("MATTER_STORE_UNAVAILABLE".to_owned()))?;
            let (attachments_json, complete) = match &original {
                Some(o) => (
                    o.encode()
                        .ok_or_else(|| RpcError::invalid_params("INVALID_ATTACHMENTS"))?,
                    true,
                ),
                None => {
                    let parts: Vec<_> = attachments
                        .iter()
                        .map(crate::worker_delivery_rpc::hydrated_value_to_queued_meta)
                        .collect();
                    let raw = serde_json::to_string(&parts)
                        .map_err(|_| RpcError::invalid_params("INVALID_ATTACHMENTS"))?;
                    (raw, queue_material_complete(&params, &parts))
                }
            };
            let (engine_kind, supports_mid_turn_steer) =
                crate::worker_delivery_rpc::resolve_workspace_engine(
                    &ctx.project_host,
                    workspace_id,
                    Some(&target_conv_id),
                );
            let now_ms = chrono::Utc::now().timestamp_millis();
            let cmd = peer_store::matter::v11::EnqueueDeliveryCmd {
                delivery_id: input_id.clone(),
                scope: workspace_id.to_owned(),
                target_kind: peer_store::matter::v11::DeliveryTargetKind::MainChat,
                target_id: target_conv_id.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(target_conv_id.clone()),
                sender_kind: peer_store::matter::v11::DeliverySenderKind::User,
                sender_ref: format!("owner:{surface}"),
                intent: peer_store::matter::v11::DeliveryIntent::Followup,
                body_text: text.to_owned(),
                attachments_json,
                engine_kind,
                supports_mid_turn_steer,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: format!("submit_input:{}", std::process::id()),
                claim_ttl_ms: 120_000,
                now_ms,
            };
            let unconfirmed = || RpcError::internal_error("DELIVERY_UNCONFIRMED");
            // Only the negotiated desktop can hand over a complete original.
            // The same host selects admission, authenticated list and edits.
            let scoped = surface == "desktop" && ctx.input_negotiated()
                && host.supervisor().uses_scoped_queue(
                    peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat,
                ).map_err(|_| unconfirmed())?;
            #[cfg(feature = "local-acceptance")]
            if !scoped {
                return Err(unconfirmed());
            }
            if original.is_some() && !scoped {
                return Err(unconfirmed());
            }
            let queued = if scoped {
                use peer_store::matter::v10::actor::send_record::{QueueAnswer, QueueDecision};
                let registration = params["registrationId"].as_str().ok_or_else(unconfirmed)?;
                let current = || {
                    let (profile, revision) = host.profiles().read_strict_with_revision(workspace_id).ok()??;
                    (ctx.input_negotiated() && profile.is_active() && profile.workspace_id == workspace_id
                        && profile.registration_id.as_deref() == Some(registration)
                        && !peer_store::ReadDeadline::expired()).then_some(revision)
                };
                let before = current().ok_or_else(unconfirmed)?;
                if !peer_protocol::delivery_receipt::valid_input(&params) || !complete {
                    return Err(unconfirmed());
                }
                #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
                if !ctx.project_host.desktop_input_writer(workspace_id)
                    || current().as_ref() != Some(&before)
                {
                    return Err(unconfirmed());
                }
                if !host.holds_lease(workspace_id) {
                    return Err(unconfirmed());
                }
                let decision = actor.decide_desktop_queue(cmd, registration.into(), host.host_id().into(),
                    ctx.project_host.owner_epoch().into(), hint_active).map_err(|_| unconfirmed())?;
                if let QueueDecision::Committed(answer) | QueueDecision::Replay(answer) = &decision {
                    let stored = peer_store::matter::v10::actor::send_record::read_queue_answer(
                        host.data_home(), workspace_id.into(), registration.into(), target_conv_id.clone(),
                        input_id.clone(), peer_store::ReadDeadline::after(Duration::from_secs(5)),
                    ).map_err(|_| unconfirmed())?;
                    if stored.as_ref() != Some(answer) || current().as_ref() != Some(&before) {
                        return Err(unconfirmed());
                    }
                }
                match decision {
                    QueueDecision::DirectEligible => false,
                    QueueDecision::VerifyDirect => {
                        if original.is_none() || current().as_ref() != Some(&before) {
                            return Err(unconfirmed());
                        }
                        let input = host
                            .read_desktop_duplicate(
                                workspace_id,
                                &target_conv_id,
                                &input_id,
                                text,
                                &quote_refs,
                                &attachments,
                            )
                            .ok_or_else(unconfirmed)?;
                        if current().as_ref() != Some(&before) {
                            return Err(unconfirmed());
                        }
                        return Ok(
                            json!({"ok":true,"inputId":input_id,"input":input,"delivery":"queued","replayed":true}),
                        );
                    }
                    QueueDecision::Committed(QueueAnswer::Queued { .. }) => true,
                    QueueDecision::Committed(QueueAnswer::Refused { reason, .. })
                    | QueueDecision::Replay(QueueAnswer::Refused { reason, .. }) =>
                        return Ok(ok_fail(&reason)),
                    QueueDecision::Conflict => return Ok(ok_fail("OPERATION_CONFLICT")),
                    // No re-publication or new custody claim on the legacy reply.
                    QueueDecision::Replay(QueueAnswer::Queued { .. }) => return Err(unconfirmed()),
                }
            } else {
                use peer_store::matter::v11::EnqueueDeliveryOutcome as Admission;
                match actor.enqueue_main_chat_if_active(cmd, Some(target_conv_id.clone()), hint_active)
                    .map_err(|_| unconfirmed())?
                {
                    None => false,
                    Some(Admission::QueuedForNextTurn { .. } | Admission::QueuedTurnBoundary { .. }) => true,
                    Some(Admission::OperationConflict) => return Ok(ok_fail("OPERATION_CONFLICT")),
                    Some(Admission::EffectUnknownRequiresAck) => return Ok(ok_fail("EFFECT_UNKNOWN_REQUIRES_ACK")),
                    _ => return Err(unconfirmed()),
                }
            };
            if queued {
                crate::worker_delivery_rpc::emit_queue_delta(
                    &ctx.project_host,
                    workspace_id,
                    peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat,
                    &target_conv_id,
                );
                return Ok(json!({
                    "ok": true,
                    "inputId": input_id,
                    "status": "queued_for_next_turn",
                    "delivery": "queued_for_next_turn",
                    "queued": true,
                    "input": {
                        "inputId": input_id,
                        "text": text,
                        "status": "queued_for_next_turn",
                    },
                }));
            }
        }
    }
    let input_request = SubmitInputRequest {
        workspace_id,
        input_id: &input_id,
        surface,
        text,
        anchor_refs,
        quote_refs,
        task_refs,
        attachment_refs,
        attachments,
        answer_to: answer_to.clone(),
        history_ref: None,
        history_snapshot_id: None,
        history_confirmed: None,
    };
    if let Some(id) = matter_id {
        if params["inputId"]
            .as_str()
            .is_none_or(|v| v.trim().is_empty())
        {
            return Ok(ok_fail("INVALID_INPUT_ID"));
        }
        let expected = match &params["expectedVersion"] {
            Value::Null => None,
            v if v.is_i64() => v.as_i64(),
            _ => return Ok(ok_fail("INVALID_INPUT")),
        };
        return match host.submit_bound_input(
            &input_request,
            id,
            runtime_override.as_ref(),
            expected,
        ) {
            Ok(input) => {
                ctx.project_host
                    .emit_conversation_changed(workspace_id, None);
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                Ok(json!({"ok":true,"input":input,"delivery":"queued"}))
            }
            Err(err) => Ok(ok_fail(err.code)),
        };
    }
    let direct = || {
        host.submit_conversation_input(&input_request, conversation_id, runtime_override.as_ref())
    };
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    let input_result = if let Some((conversation, record)) =
        ctx.project_host
            .manual_send(ctx, &params, conversation_id, &input_id)
    {
        host.submit_desktop_input_observed(
            &input_request,
            conversation,
            runtime_override.as_ref(),
            record,
        )
    } else {
        direct()
    };
    #[cfg(not(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    )))]
    let input_result = direct();
    let input = match input_result {
        Ok(i) => i,
        Err(err) => {
            if err.code == peer_contract::delivery_receipt::DIRECT_BUSY
                && ctx.input_negotiated()
                && surface == "desktop"
                && conversation_id.is_some()
                && params["registrationId"].is_string()
                && params["inputId"] == input_id
            {
                return Ok(json!({"ok":false, "inputId":input_id, "code":err.code}));
            }
            if err.code == "QUESTION_CLOSED" {
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                ctx.project_host
                    .emit_conversation_changed(workspace_id, None);
                return Ok(ok_fail("QUESTION_CLOSED"));
            }
            if matches!(
                err.code,
                "IO_ERROR" | "CORRUPT_INPUT_QUEUE" | "INPUT_QUEUE_LIMIT" | "STORE_LOCK_BUSY"
            ) {
                ctx.project_host
                    .report_input_queue_error(workspace_id, err.code);
                // A write or fsync error may occur after recording the original
                // identity. Keep the caller's receipt uncertain and retryable.
                return Ok(ok_fail("INPUT_QUEUE_UNAVAILABLE"));
            }
            let code = submit_input_error_code(err.code);
            if code.starts_with("CONVERSATION_") || code.starts_with("HANDOFF_") {
                return Ok(conversation_runtime_error(err));
            }
            return Ok(json!({
                "ok": false,
                "code": code,
                "message": err.detail,
            }));
        }
    };

    let answer_str = answer_to.as_deref().unwrap_or("");
    let sid = session_id_from_answer(answer_str);
    let mut delivery = "queued";
    if ctx.project_host.is_enabled()
        && (host.holds_lease(workspace_id)
            || (!ctx.project_host.is_yield_cooled_down(workspace_id)
                && host.leases_status_readonly(workspace_id).is_none()))
    {
        if matter_id.is_none() && answer_to.is_none() {
            let conv_key = crate::worker_delivery_rpc::resolve_main_chat_conversation_id(
                &ctx.project_host,
                workspace_id,
                conversation_id,
            );
            crate::worker_delivery_rpc::sync_main_chat_slot(
                &ctx.project_host,
                workspace_id,
                &conv_key,
                peer_store::matter::v11::ExecutionSlotPhase::Preparing,
                Some(format!("input-{input_id}")),
                Some(false),
            );
        }
        ctx.project_host
            .commit_pending_foreground_timeline(workspace_id);
        ctx.project_host.wake_workspace_for_user_input(workspace_id);
    } else if !answer_str.is_empty() && !sid.is_empty() {
        match host.deliver_offline_answer(workspace_id, sid, &input.text) {
            Ok(res) if res["error"] == "workspace_mismatch" => {
                return Ok(json!({
                    "ok": false,
                    "code": "NOT_FOUND",
                    "input": input,
                }));
            }
            Ok(res) if res["userIntervened"] == true => {
                delivery = "user_intervened";
            }
            _ => {}
        }
    }

    ctx.project_host
        .emit_conversation_changed(workspace_id, matter_id);
    ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    let mut reply = json!({"ok": true, "input": input, "delivery": delivery});
    if ctx.input_negotiated() {
        reply["inputId"] = json!(input.input_id);
    }
    Ok(reply)
}

// ---------------------------------------------------------------------------
// 6. project.bot.stopResponse
// ---------------------------------------------------------------------------

pub fn handle_stop_response(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let turn_id = params
        .get("turnId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if workspace_id.is_empty() || turn_id.is_empty() || turn_id.len() > 200 {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    if ctx
        .project_host
        .host()
        .profiles()
        .read(workspace_id)
        .filter(BotProfile::is_active)
        .is_none()
    {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let res = ctx.project_host.stop_turn(workspace_id, turn_id);
    if res["ok"] == true {
        ctx.project_host
            .emit_conversation_changed(workspace_id, None);
        ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    }
    Ok(res)
}

// ---------------------------------------------------------------------------
// 7. project.bot.cancelSession
// ---------------------------------------------------------------------------

pub fn handle_cancel_session(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if session_id.is_empty() {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let reason = params
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("user_cancel");
    let host = ctx.project_host.host();
    let workspace_id = if let Some(ws) = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ws.to_owned()
    } else if let Some(proj) = get_session_projected(&ctx.config.data_home, session_id, None)
        && let Some(ws) = proj["workspaceId"].as_str()
    {
        ws.to_owned()
    } else {
        return Ok(ok_fail("NOT_FOUND"));
    };

    if let Err(resp) = ensure_lease_for_mutation(ctx, &workspace_id) {
        return Ok(resp);
    }
    ctx.project_host
        .cancel_live_worker(session_id, "user_cancelled");
    match host
        .supervisor()
        .control_session(&workspace_id, session_id, "cancel", reason, true)
    {
        Ok(_) => {
            ctx.project_host.emit_changed(vec![workspace_id.clone()]);
            if ctx.project_host.is_enabled() {
                ctx.project_host.wake_workspace(&workspace_id);
            }
            let session = get_session_projected(&ctx.config.data_home, session_id, None)
                .unwrap_or_else(|| json!({ "sessionId": session_id, "workspaceId": workspace_id, "status": "cancelled" }));
            Ok(json!({ "ok": true, "session": session }))
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 8. project.bot.resumeSession
// ---------------------------------------------------------------------------

pub async fn handle_resume_session(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let request_id = params
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let host = ctx.project_host.host();
    let lock =
        is_valid_workspace_id(workspace_id).then(|| ctx.project_host.workspace_lock(workspace_id));
    let _ws_guard = match lock {
        Some(ref m) => Some(m.lock().await),
        None => None,
    };
    let resumed = host.resume_session_with_anchor(workspace_id, session_id, request_id);
    drop(_ws_guard);
    match resumed {
        Ok(session) => {
            promote_and_spawn_workers(ctx, workspace_id);
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            Ok(json!({ "ok": true, "session": session }))
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 8b. project.bot.verifySession (ADR 134 — UI-triggered bounded re-verify)
// ---------------------------------------------------------------------------

pub async fn handle_verify_session(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let focus = params
        .get("focus")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !is_valid_workspace_id(workspace_id)
        || session_id.is_empty()
        || focus.is_some_and(|s| s.chars().count() > 500)
    {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    match ctx
        .project_host
        .verify_session_now(
            workspace_id,
            session_id,
            focus,
            params["operationId"].as_str(),
            params["expectedVersion"].as_i64(),
            params["expectedResultId"].as_str(),
        )
        .await
    {
        Ok(result) => Ok(json!({
            "ok": true,
            "sessionId": session_id,
            "result": result,
        })),
        Err(err) => Ok(json!({
            "ok": false,
            "code": err.code,
            "message": err.detail,
        })),
    }
}

// ---------------------------------------------------------------------------
// 9. project.bot.decideObligation
// ---------------------------------------------------------------------------

pub async fn handle_decide_obligation(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let grant_id = params.get("grantId").and_then(Value::as_str).unwrap_or("");
    if !is_valid_workspace_id(workspace_id) || grant_id.trim().is_empty() {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let host = ctx.project_host.host();
    let Some(profile) = host
        .profiles()
        .read(workspace_id)
        .filter(BotProfile::is_active)
    else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    let Some(parent_conv_id) = profile.agent_conversation_id else {
        return Ok(ok_fail("CONVERSATION_REQUIRED"));
    };
    if let Err(resp) = ensure_lease_for_mutation(ctx, workspace_id) {
        return Ok(resp);
    }
    if let Err(err) = host.coordination().ensure_snapshot(workspace_id) {
        return Ok(ok_fail(err.code));
    }

    let decision = params
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("confirm");
    let svc = host.obligation_service();
    let log_decide = |ok: bool, code: Option<&str>, result_opt: Option<&Value>| {
        let legacy = result_opt
            .and_then(|r| r.get("legacy"))
            .filter(|v| v.is_object());
        crate::obligation_log::append_obligation_log(
            &ctx.config.data_home,
            &json!({
                "event": "decide",
                "workspaceId": workspace_id,
                "grantId": grant_id,
                "ok": ok,
                "code": code,
                "check": legacy.and_then(|l| l.get("check")),
                "seal": legacy.and_then(|l| l.get("seal")),
                "change": legacy.and_then(|l| l.get("change")),
                "file": legacy.and_then(|l| l.get("file")),
            }),
        );
    };
    let result = if decision == "revoke" {
        match svc.revoke_grant(workspace_id, grant_id) {
            Ok(res) => res,
            Err(err) => {
                log_decide(false, Some(err.code), None);
                return Ok(ok_fail(err.code));
            }
        }
    } else {
        let confirmed = match svc.confirm_grant(workspace_id, Some(&parent_conv_id), grant_id) {
            Ok(c) => c,
            Err(err) => {
                log_decide(false, Some(err.code), None);
                return Ok(ok_fail(err.code));
            }
        };
        let items = confirmed["grant"]["items"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            confirmed
        } else {
            let resolve_items: Vec<Value> = items
                .iter()
                .map(|item| {
                    json!({
                        "sessionId": item["sessionId"],
                        "operationId": item["operationId"],
                        "actions": item["actions"],
                    })
                })
                .collect();
            let idem_key = format!("panel-{grant_id}");
            match svc
                .resolve(
                    workspace_id,
                    &parent_conv_id,
                    grant_id,
                    &idem_key,
                    &resolve_items,
                    "",
                )
                .await
            {
                Ok(resolved) => resolved,
                Err(err) => {
                    log_decide(false, Some(err.code), None);
                    return Ok(ok_fail(err.code));
                }
            }
        }
    };

    let ok = result["ok"] == true;
    let err_code = if ok {
        None
    } else {
        result["error"]
            .as_str()
            .or_else(|| result["code"].as_str())
            .or(Some("failed"))
    };
    log_decide(ok, err_code, Some(&result));

    ctx.project_host
        .emit_obligation_grants(peer_contract::events::Grants {
            workspace_id: workspace_id.to_owned(),
            turn_id: None,
            grant_id: Some(grant_id.into()),
            decision: Some(decision.into()),
            session_id: None,
        });
    ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    if ctx.project_host.is_enabled() {
        ctx.project_host.wake_workspace(workspace_id);
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// 10. project.bot.requestClaimClosure
// ---------------------------------------------------------------------------

pub async fn handle_request_claim_closure(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let claim_id = params["claimId"].as_str().filter(|id| !id.is_empty());
    if !is_valid_workspace_id(workspace_id) || (session_id.trim().is_empty() == claim_id.is_none())
    {
        return Ok(ok_fail("invalid_input"));
    }
    let host = ctx.project_host.host();
    let Some(profile) = host
        .profiles()
        .read(workspace_id)
        .filter(BotProfile::is_active)
    else {
        return Ok(ok_fail("claim_not_found"));
    };
    if ensure_lease_for_mutation(ctx, workspace_id).is_err() {
        return Ok(ok_fail("obligation_unavailable"));
    }
    if host.coordination().ensure_snapshot(workspace_id).is_err() {
        return Ok(ok_fail("obligation_unavailable"));
    }

    let svc = host.obligation_service();
    let Ok(parent_conv_id) = host.logical_main(&profile) else {
        return Ok(ok_fail("obligation_unavailable"));
    };
    if let Some(claim_id) = claim_id {
        let requested = match svc
            .request_legacy_claim_closure(workspace_id, &parent_conv_id, claim_id)
            .await
        {
            Ok(value) => value,
            Err(err) => {
                crate::obligation_log::append_obligation_log(
                    &ctx.config.data_home,
                    &json!({
                        "event": "request_claim_closure",
                        "workspaceId": workspace_id,
                        "claimId": claim_id,
                        "ok": false,
                        "code": err.code,
                        "grantId": Value::Null,
                    }),
                );
                return Ok(ok_fail(err.code));
            }
        };
        crate::obligation_log::append_obligation_log(
            &ctx.config.data_home,
            &json!({
                "event": "request_claim_closure",
                "workspaceId": workspace_id,
                "claimId": claim_id,
                "ok": requested["ok"] == true,
                "code": if requested["ok"] == true { Value::Null } else { requested.get("error").or_else(|| requested.get("code")).cloned().unwrap_or_else(|| json!("request_failed")) },
                "grantId": requested.get("grantId").cloned().unwrap_or(Value::Null),
            }),
        );
        if requested["ok"] == true {
            ctx.project_host
                .emit_obligation_grants(peer_contract::events::Grants {
                    workspace_id: workspace_id.to_owned(),
                    turn_id: None,
                    grant_id: requested["grantId"].as_str().map(str::to_owned),
                    decision: None,
                    session_id: None,
                });
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
        }
        return Ok(requested);
    }
    match host
        .supervisor()
        .reconcile_worker_fence(workspace_id, session_id)
    {
        Ok(Some(receipt)) => {
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            return Ok(receipt);
        }
        Err(err) => return Ok(ok_fail(err.code)),
        Ok(None) => {}
    }
    let inspected = match svc
        .inspect_async(workspace_id, None, &[session_id.to_owned()], &[])
        .await
    {
        Ok(v) => v,
        Err(err) => return Ok(ok_fail(err.code)),
    };
    let Some(item) = inspected["items"]
        .as_array()
        .and_then(|arr| {
            arr.iter().find(|row| {
                row["sessionId"].as_str() == Some(session_id) && row.get("error").is_none()
            })
        })
        .cloned()
    else {
        return Ok(ok_fail("claim_not_found"));
    };

    let allowed: Vec<&str> = item["allowedActions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if item["closeClaimAvailable"] != true || !allowed.contains(&"close_claim") {
        return Ok(ok_fail("claim_not_closeable"));
    }
    let mut actions = vec![json!("close_claim")];
    if allowed.contains(&"acknowledge_unknown") {
        actions.push(json!("acknowledge_unknown"));
    }
    let requested = match svc
        .request_authorization(
            workspace_id,
            &parent_conv_id,
            &[json!({
                "obligationId": item["obligationId"],
                "sessionId": session_id,
                "operationId": item["operationId"],
                "evidenceRevision": item["evidenceRevision"],
                "actions": actions,
            })],
        )
        .await
    {
        Ok(v) => v,
        Err(err) => return Ok(ok_fail(err.code)),
    };

    crate::obligation_log::append_obligation_log(
        &ctx.config.data_home,
        &json!({
            "event": "request_claim_closure",
            "workspaceId": workspace_id,
            "sessionId": session_id,
            "ok": requested["ok"] == true,
            "code": if requested["ok"] == true { Value::Null } else { requested.get("error").or_else(|| requested.get("code")).cloned().unwrap_or_else(|| json!("request_failed")) },
            "grantId": requested.get("grantId").cloned().unwrap_or(Value::Null),
        }),
    );
    ctx.project_host
        .emit_obligation_grants(peer_contract::events::Grants {
            workspace_id: workspace_id.to_owned(),
            turn_id: None,
            grant_id: requested["grantId"].as_str().map(str::to_owned),
            decision: None,
            session_id: Some(session_id.into()),
        });
    ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    Ok(requested)
}

// ---------------------------------------------------------------------------
// 11. project.bot.decideApproval
// ---------------------------------------------------------------------------

tokio::task_local! {
    // Stays in this authenticated request, outside the Vault intent/receipt payload.
    static UPLOAD_SELECTION: Option<std::path::PathBuf>;
}

fn upload_approval(row: &Value) -> bool {
    row["capabilityId"] == "local.browser.transfer"
        && row["approvalScope"]["arguments"]["action"] == "upload"
}

pub async fn handle_decide_approval(
    ctx: &ServerContext,
    mut params: Value,
) -> Result<Value, RpcError> {
    let field = params
        .as_object_mut()
        .and_then(|p| p.remove("selectedUploadPath"));
    let allow_once = params["decision"] == "allow_once"
        || (params["decision"] == "approve"
            && (params["duration"].is_null() || params["duration"] == "once"));
    let approve = allow_once
        || matches!(
            params["decision"].as_str(),
            Some("allow_always" | "approve")
        );
    let mut path = None;
    if approve
        && (field.is_some()
            || params["decision"] == "allow_once"
                && params["approvalId"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("approval-browser-v1-")))
    {
        let home = &ctx.config.data_home;
        let row = params["workspaceId"]
            .as_str()
            .filter(|ws| is_valid_workspace_id(ws))
            .zip(params["approvalId"].as_str())
            .and_then(|(ws, id)| find_approval(home, ws, id));
        if let Some(row) = row.as_ref().filter(|r| upload_approval(r)) {
            let selected = field
                .and_then(|v| {
                    serde_json::from_value::<peer_protocol::vault::BrowserUploadApprovalSelection>(
                        json!({"selectedUploadPath":v}),
                    )
                    .ok()
                })
                .and_then(|v| v.selected_upload_path);
            if !allow_once
                || !selected.as_ref().is_some_and(|p| {
                    peer_runtime::providers::browser::upload::check_selection(home, row, p, false)
                        .is_ok()
                })
            {
                return Ok(ok_fail("BROWSER_UPLOAD_SELECTION_REQUIRED"));
            }
            path = selected;
        } else if field.is_some() {
            return Ok(ok_fail("INVALID_INPUT"));
        }
    }
    UPLOAD_SELECTION
        .scope(path, vault_approval::decide(ctx, params))
        .await
}

pub(crate) async fn handle_remote_approval(
    ctx: &ServerContext,
    params: Value,
    authorize: impl FnOnce(&Value) -> Result<Value, &'static str>,
) -> Result<Value, RpcError> {
    vault_approval::decide_remote(ctx, params, authorize).await
}

async fn decide_approval_legacy(
    ctx: &ServerContext,
    params: Value,
    expected: Option<&Value>,
) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let approval_id = params
        .get("approvalId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let decision = match params.get("decision").and_then(Value::as_str) {
        Some("approve") => "approved",
        Some("cancel") => "cancelled",
        Some("reject" | "deny") => "denied",
        _ => return Ok(ok_fail("INVALID_INPUT")),
    };
    if !is_valid_workspace_id(workspace_id) || approval_id.trim().is_empty() {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let duration = if decision != "approved" {
        "denied"
    } else if params.get("duration").and_then(Value::as_str) == Some("task") {
        "task"
    } else {
        "once"
    };

    let data_home = &ctx.config.data_home;
    let store = ApprovalStore::new(data_home);
    let mut current = match find_approval(data_home, workspace_id, approval_id) {
        Some(row) => row,
        None => return Ok(ok_fail("NOT_FOUND")),
    };

    if expected.is_some_and(|expected| expected != &current) {
        return Ok(ok_fail("APPROVAL_STALE_REVISION"));
    }

    if decision == "approved"
        && upload_approval(&current)
        && !UPLOAD_SELECTION.try_with(Option::is_some).unwrap_or(false)
    {
        return Ok(ok_fail("BROWSER_UPLOAD_SELECTION_REQUIRED"));
    }
    let direct = ApprovalStore::is_project_turn(&current);
    if direct
        && let Some(l) = current["conversationId"].as_str()
        && let Some(bot) = peer_project_agent::BotProfileStore::new(data_home)
            .read(workspace_id)
            .and_then(|p| p.registration_id)
    {
        let Ok(k) = peer_store::matter::v10::MatterKernelV10::open_live(data_home) else {
            return Ok(ok_fail("APPROVAL_STALE"));
        };
        if k.logical_for_bot(workspace_id, &bot)
            .ok()
            .flatten()
            .as_deref()
            == Some(l)
            && !k
                .approval_live(
                    workspace_id,
                    l,
                    current["turnId"].as_str().unwrap_or_default(),
                    approval_id,
                    chrono::Utc::now().timestamp_millis(),
                )
                .unwrap_or(false)
        {
            return Ok(ok_fail("APPROVAL_STALE"));
        }
    }
    if direct
        && current["capabilityId"] == "local.project.concierge.create"
        && (params["decision"] == "reject"
            || (decision == "approved" && params["duration"] != "once")
            || (!params["duration"].is_null() && params["duration"] != "once"))
    {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    // Direct cards send "denied" on reject/cancel. It must never grant approval.
    if direct
        && params.get("duration").is_some_and(|value| {
            !value.is_null()
                && value != "once"
                && value != "task"
                && (value != "denied" || decision == "approved")
        })
    {
        return Ok(ok_fail("INVALID_APPROVAL_DURATION"));
    }
    if direct && duration == "task" {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    // Expire past-deadline open/stale approvals before deciding
    let now_str = now_iso();
    let now_ms = parse_iso_ms(&now_str).unwrap_or(0);
    if matches!(current["state"].as_str(), Some("open" | "stale"))
        && let Some(dl) = current["deadlineAt"].as_str().and_then(parse_iso_ms)
        && dl <= now_ms
    {
        if current["state"].as_str() == Some("open")
            && ctx.project_host.is_live_approval_mirrored(approval_id) == Some(false)
        {
            let _ = ctx
                .project_host
                .settle_live_approval(approval_id, LocalPermissionDecision::Timeout);
            let mut settled = None;
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if let Some(row) = find_approval(data_home, workspace_id, approval_id)
                    && approval_terminal_state(row["state"].as_str().unwrap_or(""))
                {
                    settled = Some(row);
                    break;
                }
            }
            current = settled.unwrap_or_else(|| {
                let latest = find_approval(data_home, workspace_id, approval_id).unwrap_or(current);
                if !approval_terminal_state(latest["state"].as_str().unwrap_or("")) {
                    store
                        .decide(
                            &latest,
                            ApprovalState::Expired,
                            ApprovalDecision::Policy,
                            &now_str,
                            Some("permission_timeout"),
                            None,
                        )
                        .unwrap_or(latest)
                } else {
                    latest
                }
            });
        } else {
            let was_stale = current["state"] == "stale";
            let saved = store
                .decide(
                    &current,
                    ApprovalState::Expired,
                    ApprovalDecision::Policy,
                    &now_str,
                    Some("permission_timeout"),
                    None,
                )
                .unwrap_or(current);
            if saved["state"].as_str().is_some() {
                let _ = ctx
                    .project_host
                    .settle_live_approval(approval_id, LocalPermissionDecision::Timeout);
            }
            if was_stale && saved["state"] == "expired" {
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            }
            current = saved;
        }
    }

    let is_plan = is_plan_approval(&current);
    if !is_plan && matches!(current["state"].as_str(), Some("open" | "stale")) {
        match check_policy_stamp_for_approval(data_home, &current) {
            Ok(true) => {}
            Err(StoreError::NotFound | StoreError::OutOfScope | StoreError::InvalidInput) => {
                return Ok(ok_fail("NOT_FOUND"));
            }
            Err(_) => return Ok(ok_fail("POLICY_UNAVAILABLE")),
            Ok(false) => {
                let saved = if current["state"].as_str() == Some("open")
                    && ctx.project_host.is_live_approval_mirrored(approval_id) == Some(false)
                {
                    let _ = ctx
                        .project_host
                        .settle_live_approval(approval_id, LocalPermissionDecision::Deny);
                    let mut settled = None;
                    for _ in 0..50 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        if let Some(row) = find_approval(data_home, workspace_id, approval_id)
                            && approval_terminal_state(row["state"].as_str().unwrap_or(""))
                        {
                            settled = Some(row);
                            break;
                        }
                    }
                    settled.or_else(|| expire_drifted_approval(&store, &current))
                } else {
                    let saved = expire_drifted_approval(&store, &current);
                    let _ = ctx
                        .project_host
                        .settle_live_approval(approval_id, LocalPermissionDecision::Deny);
                    saved
                };
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                let Some(saved) = saved else {
                    return Ok(ok_fail("APPROVAL_STALE_REVISION"));
                };
                return Ok(json!({ "ok": true, "approval": saved }));
            }
        }
    }

    let host = ctx.project_host.host();
    if approval_terminal_state(current["state"].as_str().unwrap_or("")) {
        if decision == "approved"
            && current["state"] == "approved"
            && is_plan
            && let Some(sid) = current["sessionId"].as_str()
            && let Some(mut plan) = host.supervisor().find_plan_by_session(workspace_id, sid)
            && plan["delegationOrigin"]["phase"] == "awaiting_approval"
        {
            let _ = ensure_lease_for_mutation(ctx, workspace_id);
            plan["status"] = json!("accepted");
            plan["delegationOrigin"]["phase"] = json!("queued");
            plan["updatedAt"] = json!(now_iso());
            let _ = host.supervisor().save_plan_json(&plan);
            if ctx.project_host.is_enabled()
                && let Ok(promoted) = host.supervisor().promote_queued(workspace_id, true)
            {
                for psid in promoted.start {
                    ctx.project_host.spawn_worker_session(workspace_id, &psid);
                }
            }
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            return Ok(json!({ "ok": true, "approval": current, "resumed": true }));
        }
        return Ok(json!({ "ok": true, "approval": current }));
    }

    let session_id = current["sessionId"].as_str().map(str::to_owned);
    if decision == "approved"
        && let Some(ref sid) = session_id
        && let Some(proj) = get_session_projected(data_home, sid, None)
        && matches!(
            proj["status"].as_str(),
            Some("paused" | "superseded" | "cancelled")
        )
    {
        return Ok(ok_fail("SESSION_PAUSED"));
    }

    if is_plan {
        if let Err(resp) = ensure_lease_for_mutation(ctx, workspace_id) {
            return Ok(resp);
        }
        let approve = decision == "approved";
        match host
            .supervisor()
            .decide_plan_approval(workspace_id, approval_id, approve, true)
        {
            Ok(summary) => {
                if approve
                    && ctx.project_host.is_enabled()
                    && let Ok(promoted) = host.supervisor().promote_queued(workspace_id, true)
                {
                    for sid in promoted.start {
                        ctx.project_host.spawn_worker_session(workspace_id, &sid);
                    }
                }
                let updated =
                    find_approval(data_home, workspace_id, approval_id).unwrap_or(current);
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                return Ok(json!({
                    "ok": true,
                    "approval": updated,
                    "resumed": summary,
                }));
            }
            Err(err) => return Ok(ok_fail(err.code)),
        }
    }

    if decision == "approved"
        && ApprovalStore::worker_review_required(&current)
        && !ApprovalStore::worker_decision_allowed(
            &current,
            if duration == "task" {
                "allow_task"
            } else {
                "allow_once"
            },
        )
    {
        return Ok(ok_fail("APPROVAL_REVIEW_REQUIRED"));
    }

    let image_read = current["capabilityId"] == "local.image.read";
    if current["state"].as_str() == Some("open") {
        let image_conversation = if image_read
            && decision == "approved"
            && ctx
                .project_host
                .is_live_approval_mirrored(approval_id)
                .is_some()
        {
            if ApprovalStore::image_read_scope(&current).is_none() {
                return Ok(ok_fail("IMAGE_AUTHORIZATION_UNAVAILABLE"));
            }
            if duration == "task" {
                let Some(conversation) = image_grant_conversation(data_home, &current, &now_iso())
                else {
                    return Ok(ok_fail("IMAGE_AUTHORIZATION_UNAVAILABLE"));
                };
                Some(conversation)
            } else {
                None
            }
        } else {
            None
        };
        if decision == "approved" && upload_approval(&current) {
            let selected = duration == "once"
                && UPLOAD_SELECTION
                    .try_with(|p| {
                        p.as_deref().is_some_and(|path| {
                            peer_runtime::providers::browser::upload::check_selection(
                                data_home, &current, path, true,
                            )
                            .is_ok()
                        })
                    })
                    .unwrap_or(false);
            if !selected {
                return Ok(ok_fail("BROWSER_UPLOAD_SELECTION_REQUIRED"));
            }
        }
        let perm_dec = match (decision, duration) {
            // The generic session cache cannot replace the exact image grant.
            ("approved", "task") if !image_read => LocalPermissionDecision::ApproveSession,
            ("approved", _) => LocalPermissionDecision::Approve,
            ("cancelled", _) => LocalPermissionDecision::Cancel,
            _ => LocalPermissionDecision::Deny,
        };
        let settled = if decision == "approved" && ApprovalStore::worker_review_required(&current) {
            ctx.project_host
                .settle_reviewed_worker_approval(&current, perm_dec)
        } else {
            ctx.project_host.settle_live_approval(approval_id, perm_dec)
        };
        if settled.is_some() {
            // Wait briefly for the running engine or mirrored waiter to persist the decided row.
            let mut latest = None;
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if let Some(row) = find_approval(data_home, workspace_id, approval_id)
                    && approval_terminal_state(row["state"].as_str().unwrap_or(""))
                {
                    latest = Some(row);
                    break;
                }
            }
            let final_row = latest
                .or_else(|| find_approval(data_home, workspace_id, approval_id))
                .unwrap_or_else(|| current.clone());
            let remember_failed = image_conversation.is_some_and(|conversation| {
                final_row["state"] == "approved"
                    && (check_policy_stamp_for_approval(data_home, &final_row) != Ok(true)
                        || store
                            .remember_live_image_read(&current, &final_row, &conversation)
                            .is_err())
            });
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            if remember_failed {
                return Ok(ok_fail("IMAGE_AUTHORIZATION_UNAVAILABLE"));
            }
            if direct && final_row["state"] == "open" {
                return Ok(json!({ "ok": true, "approval": final_row, "decisionPending": true }));
            }
            return Ok(json!({ "ok": true, "approval": final_row }));
        }
        if decision != "denied" || !ApprovalStore::worker_review_required(&current) {
            // No live waiter can continue this call.
            let saved = store
                .decide(
                    &current,
                    ApprovalState::Expired,
                    ApprovalDecision::Policy,
                    &now_str,
                    Some("permission_unavailable"),
                    None,
                )
                .unwrap_or(current);
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            return Ok(json!({ "ok": true, "approval": saved }));
        }
    }

    if direct {
        return Ok(ok_fail("permission_unavailable"));
    }

    // Stale approval decision + session resume
    let target_state = match decision {
        "approved" => ApprovalState::Approved,
        "cancelled" => ApprovalState::Cancelled,
        _ => ApprovalState::Denied,
    };
    let reason = match target_state {
        ApprovalState::Cancelled => Some("permission_cancelled"),
        ApprovalState::Denied => Some("local_user_denied"),
        _ => None,
    };
    let decided_at = now_iso();
    let saved = if image_read && current["state"] == "stale" {
        let grant_conversation = if target_state == ApprovalState::Approved && duration == "task" {
            let Some(conversation) = image_grant_conversation(data_home, &current, &decided_at)
            else {
                return Ok(ok_fail("IMAGE_AUTHORIZATION_UNAVAILABLE"));
            };
            Some(conversation)
        } else {
            None
        };
        store.decide_stale_image_read(
            &current,
            target_state,
            &decided_at,
            grant_conversation.as_deref(),
        )
    } else {
        store.decide(
            &current,
            target_state,
            ApprovalDecision::LocalUser,
            &decided_at,
            reason,
            None,
        )
    };
    let saved = match saved {
        Ok(row) => row,
        Err(StoreError::InvalidInput) if image_read => {
            return Ok(ok_fail("IMAGE_AUTHORIZATION_UNAVAILABLE"));
        }
        Err(_) => return Ok(ok_fail("NOT_FOUND")),
    };

    let mut resumed_val: Option<Value> = None;
    if decision == "approved"
        && let Some(ref sid) = session_id
        && ensure_lease_for_mutation(ctx, workspace_id).is_ok()
    {
        if let Ok(sum) = host.supervisor().resume_session(workspace_id, sid, true) {
            resumed_val = serde_json::to_value(sum).ok();
        }
        if ctx.project_host.is_enabled()
            && let Ok(promoted) = host.supervisor().promote_queued(workspace_id, true)
        {
            for psid in promoted.start {
                ctx.project_host.spawn_worker_session(workspace_id, &psid);
            }
        }
    }

    ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    let mut out = json!({ "ok": true, "approval": saved });
    if let Some(resumed) = resumed_val {
        out["resumed"] = resumed;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 12. project.bot.startFamiliarize
// ---------------------------------------------------------------------------

pub fn handle_start_familiarize(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_WORKSPACE"));
    }
    let host = ctx.project_host.host();
    let sel = resolve_worker_selection(ctx, workspace_id);
    match host.start_familiarize(workspace_id, sel) {
        Ok(res) => {
            if let FamiliarizeKind::Research {
                session_id: Some(_),
            } = res.kind
            {
                promote_and_spawn_workers(ctx, workspace_id);
            }
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            ctx.project_host
                .emit_conversation_changed(workspace_id, None);
            Ok(match res.kind {
                FamiliarizeKind::Skipped => {
                    json!({ "ok": true, "kind": "skipped", "reused": true })
                }
                FamiliarizeKind::Blank => json!({
                    "ok": true,
                    "kind": "blank",
                    "reused": res.reused,
                }),
                FamiliarizeKind::Research { session_id } => json!({
                    "ok": true,
                    "kind": "research",
                    "reused": res.reused,
                    "sessionId": session_id,
                }),
            })
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 13. project.bot.confirmResult
// ---------------------------------------------------------------------------

pub fn handle_confirm_result(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let stage = params.get("stage").and_then(Value::as_str);
    if workspace_id.is_empty() || session_id.is_empty() {
        return Ok(ok_fail("NOT_FOUND"));
    }
    if let Some(st) = stage
        && !matches!(st, "manual_completion" | "result_acceptance")
    {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let Some(projected) = get_session_projected(&ctx.config.data_home, session_id, None) else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    if projected["workspaceId"].as_str() != Some(workspace_id) {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let host = ctx.project_host.host();
    let res = if stage == Some("manual_completion") {
        let token = params
            .get("reviewToken")
            .and_then(Value::as_str)
            .unwrap_or("");
        match host.confirm_completion_review(workspace_id, session_id, token) {
            Ok(v) => {
                if v["ok"] == true {
                    promote_and_spawn_workers(ctx, workspace_id);
                    v
                } else {
                    ok_fail(v["error"].as_str().unwrap_or("NOT_CONFIRMABLE"))
                }
            }
            Err(err) => ok_fail(err.code),
        }
    } else {
        match host.confirm_session_result(workspace_id, session_id, None) {
            Ok(decision) => {
                if decision.accepted_by.is_some() {
                    if ctx.project_host.is_enabled() {
                        ctx.project_host.wake_workspace(workspace_id);
                    }
                    json!({ "ok": true, "decision": decision })
                } else {
                    ok_fail("NOT_CONFIRMABLE")
                }
            }
            Err(err) => ok_fail(err.code),
        }
    };
    ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
    ctx.project_host
        .emit_conversation_changed(workspace_id, None);
    Ok(res)
}

// ---------------------------------------------------------------------------
// 14. project.bot.acceptReadme
// ---------------------------------------------------------------------------

pub fn handle_accept_readme(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let host = ctx.project_host.host();
    if host
        .profiles()
        .read(workspace_id)
        .filter(BotProfile::is_active)
        .is_none()
    {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let sel = resolve_worker_selection(ctx, workspace_id);
    match host.accept_readme(workspace_id, sel) {
        Ok(res) => {
            if res["ok"] == true {
                if res["sessionId"].as_str().is_some() {
                    promote_and_spawn_workers(ctx, workspace_id);
                }
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                ctx.project_host
                    .emit_conversation_changed(workspace_id, None);
            }
            Ok(res)
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 15. project.bot.retry
// ---------------------------------------------------------------------------

pub async fn handle_retry(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if params.get("delivery").and_then(Value::as_bool) == Some(true) {
        use peer_project_agent::matter::ConversationThreadTarget;
        if !is_valid_workspace_id(workspace_id) || params.get("turnId").is_some() {
            return Ok(ok_fail("INVALID_INPUT"));
        }
        let thread = match params.get("matterId") {
            None => ConversationThreadTarget::MainChat,
            Some(Value::String(id)) if is_valid_workspace_id(id) => {
                ConversationThreadTarget::Matter(id.to_owned())
            }
            _ => return Ok(ok_fail("INVALID_INPUT")),
        };
        ctx.project_host.wait_workspace_idle(workspace_id).await;
        if let Err(error) = ctx
            .project_host
            .host()
            .retry_input_delivery(workspace_id, &thread)
        {
            return Ok(ok_fail(error.code));
        }
        ctx.project_host.resume_workspace(workspace_id);
        ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
        return Ok(json!({ "ok": true }));
    }
    let turn_id = params
        .get("turnId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) || turn_id.is_empty() || turn_id.len() > 200 {
        return Ok(ok_fail("NOT_FOUND"));
    }
    if !ctx.project_host.try_begin_retry(workspace_id, turn_id) {
        return Ok(ok_fail("RETRY_IN_FLIGHT"));
    }
    ctx.project_host.wait_workspace_idle(workspace_id).await;
    let result = ctx.project_host.host().retry_turn(workspace_id, turn_id);
    ctx.project_host.finish_retry(workspace_id, turn_id);
    match result {
        Ok(res) => {
            if let Some(claimed) = res["claimed"].as_bool() {
                if claimed {
                    ctx.project_host.finalization_claimed(workspace_id, &res);
                    ctx.project_host
                        .emit_conversation_changed(workspace_id, res["matterId"].as_str());
                }
                return Ok(res);
            }
            if res["ok"] == true {
                if ctx.project_host.is_enabled() {
                    ctx.project_host.resume_workspace(workspace_id);
                }
                ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
                ctx.project_host
                    .emit_conversation_changed(workspace_id, None);
            }
            Ok(res)
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 16. project.bot.takeoverHost
// ---------------------------------------------------------------------------

pub fn handle_takeover_host(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let host = ctx.project_host.host();
    if host
        .profiles()
        .read(workspace_id)
        .filter(BotProfile::is_active)
        .is_none()
    {
        return Ok(ok_fail("NOT_FOUND"));
    }
    ctx.project_host.clear_yield_cooldown(workspace_id);
    if host.holds_lease(workspace_id) {
        return Ok(json!({ "ok": true, "requested": false, "alreadyHost": true }));
    }
    match host.request_takeover(workspace_id) {
        Ok(true) => {
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            Ok(json!({ "ok": true, "requested": true }))
        }
        Ok(false) => {
            // Free lease: acquire directly if host runtime is enabled
            let acquired = if ctx.project_host.is_enabled() {
                matches!(
                    host.ensure_lease(workspace_id),
                    Ok(LeaseStatus::Acquired { .. })
                )
            } else {
                false
            };
            if acquired {
                ctx.project_host.set_recovery_ready(workspace_id);
                ctx.project_host.wake_workspace(workspace_id);
            }
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            Ok(json!({ "ok": true, "requested": false, "acquired": acquired }))
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 17. project.bot.recovery
// ---------------------------------------------------------------------------

pub async fn handle_recovery(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let action = params.get("action").and_then(Value::as_str).unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let host = ctx.project_host.host();
    if host
        .profiles()
        .read(workspace_id)
        .filter(BotProfile::is_active)
        .is_none()
    {
        return Ok(ok_fail("NOT_FOUND"));
    }
    if !matches!(action, "inspect" | "restore" | "retain" | "retain_all") {
        return Ok(ok_fail("INVALID_INPUT"));
    }

    let sessions = build_recovery_session_inventory(ctx, workspace_id);
    let is_ready = ctx.project_host.is_workspace_ready(workspace_id);

    if action == "inspect" {
        return match inspect_recovery(host, workspace_id, &sessions, is_ready) {
            Ok(res) => Ok(res),
            Err(err) => Ok(ok_fail(err.code)),
        };
    }

    let plan_token = params
        .get("planToken")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !host.holds_lease(workspace_id) {
        return Ok(occupied_recovery_view(&ctx.config.data_home, workspace_id));
    }
    let Some(expected_epoch) = host.lease_epoch(workspace_id) else {
        return Ok(occupied_recovery_view(&ctx.config.data_home, workspace_id));
    };

    ctx.project_host.quiesce_workspace(workspace_id).await;
    if host.lease_epoch(workspace_id).as_deref() != Some(&expected_epoch) {
        return Ok(ok_fail("coordination_lease_lost"));
    }

    let result = match action {
        "restore" => execute_recovery_restore(
            host,
            workspace_id,
            plan_token,
            &expected_epoch,
            &sessions,
            is_ready,
        ),
        "retain" | "retain_all" => {
            let work_id = params.get("workId").and_then(Value::as_str);
            let session_id = params.get("sessionId").and_then(Value::as_str);
            execute_recovery_retain(
                host,
                workspace_id,
                action,
                plan_token,
                work_id,
                session_id,
                &expected_epoch,
                &sessions,
                is_ready,
            )
        }
        _ => Err(peer_project_agent::ProjectError::code("INVALID_INPUT")),
    };

    match result {
        Ok(res) => {
            ctx.project_host.set_recovery_ready(workspace_id);
            ctx.project_host.emit_changed(vec![workspace_id.to_owned()]);
            if ctx.project_host.is_enabled() {
                ctx.project_host.wake_workspace(workspace_id);
            }
            Ok(res)
        }
        Err(err) => Ok(ok_fail(err.code)),
    }
}

// ---------------------------------------------------------------------------
// 17. project.bot.wake
// ---------------------------------------------------------------------------

pub fn handle_wake(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("INVALID_WORKSPACE"));
    }
    let woken =
        if ctx.project_host.is_enabled() && ctx.project_host.host().holds_lease(workspace_id) {
            ctx.project_host.wake_workspace(workspace_id);
            true
        } else {
            false
        };
    Ok(json!({
        "ok": true,
        "woken": woken,
        "workspaceId": workspace_id,
    }))
}

pub fn handle_submit_coordination_decision(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let Ok(input) = serde_json::from_value::<peer_protocol::SubmitCoordinationDecision>(params)
    else {
        return Ok(ok_fail("coordination_decision_invalid"));
    };
    if !is_valid_workspace_id(&input.workspace_id) {
        return Ok(ok_fail("out_of_scope"));
    }
    let workspace = input.workspace_id.clone();
    if let Err(error) = ensure_lease_for_mutation(ctx, &workspace) {
        return Ok(error);
    }
    match ctx
        .project_host
        .host()
        .supervisor()
        .submit_coordination_decision(input)
    {
        Ok(receipt) => {
            ctx.project_host.wake_workspace(&workspace);
            Ok(json!({"ok":true,"receipt":receipt}))
        }
        Err(error) => Ok(ok_fail(error.code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
    #[test]
    fn daily_documents_and_staged_images_need_the_complete_original() {
        let image = json!({"kind":"image", "id":"a", "dataUrl":"data:image/png;base64,eA=="});
        let needs_original =
            |parts: Value| needs_desktop_original("desktop", &json!({"attachments":parts}));
        assert!(!needs_original(json!([])));
        assert!(!needs_original(json!([image, image])));
        for part in [
            json!({"kind":"text", "text":"full text"}),
            json!({"kind":"file", "blobDigest":"a".repeat(64)}),
            json!({"kind":"image", "draftBlobDigest":"b".repeat(64)}),
        ] {
            assert!(needs_original(json!([image, part])));
            assert!(!needs_desktop_original(
                "tui",
                &json!({"attachments":[part]})
            ));
        }
    }

    use crate::{CoreEngine, CoreServerConfig};
    use peer_runtime::CancellationToken;
    use std::sync::Arc;

    #[test]
    fn concurrent_policy_expiration_returns_the_committed_worker_decision() {
        let home = tempfile::tempdir().unwrap();
        let store = ApprovalStore::new(home.path());
        let row = store
            .open(
                &peer_store::HostApproval {
                    approval_id: "drift",
                    workspace_id: Some("workspace"),
                    conversation_id: "conversation",
                    stream_id: "stream",
                    plan_id: Some("plan"),
                    session_id: Some("worker"),
                    capability_id: "local.file.write",
                    args_digest: &"0".repeat(64),
                    policy_revision: "bot:workspace:conversation:1",
                    created_at: "2026-01-01T00:00:00.000Z",
                    deadline_at: None,
                },
                None,
            )
            .unwrap();
        let committed = store
            .decide(
                &row,
                ApprovalState::Expired,
                ApprovalDecision::Policy,
                "2026-01-01T00:00:01.000Z",
                Some("permission_policy_changed"),
                None,
            )
            .unwrap();
        assert_eq!(expire_drifted_approval(&store, &row), Some(committed));
        let mut missing = row;
        missing["approvalId"] = json!("missing");
        assert!(expire_drifted_approval(&store, &missing).is_none());
    }

    #[test]
    fn submit_input_error_code_preserves_controlled_domain_codes_without_swallowing() {
        for code in [
            "CONFIG_READ_FAILED",
            "EMPTY_INPUT",
            "INPUT_TOO_LARGE",
            "INVALID_INPUT_ID",
            "INPUT_THREAD_CONFLICT",
            "input_runtime_conflict",
            "runtime_scope_mismatch",
            "RUNTIME_BINDING_REJECTED",
            "RUNTIME_ADMISSION_BLOCKED",
            "invalid_runtime_binding",
            "NOT_FOUND",
            "WORKSPACE_NOT_FOUND",
            "ATTACHMENT_LIMIT",
            "INVALID_ATTACHMENT",
            "RESOURCE_FEEDBACK_RECIPIENT_CHANGED",
            "RESOURCE_FEEDBACK_ATTACHMENT_LIMIT",
            "RESOURCE_FEEDBACK_SOURCE_CHANGED",
            "INVALID_RESOURCE_FEEDBACK",
            "INTERACTIVE_FEEDBACK_UNAVAILABLE",
            "MATTER_UNAVAILABLE",
            "MATTER_RUN_UNAVAILABLE",
            "MATTER_ERASURE_PENDING",
            "MATTER_SCHEMA_UNSUPPORTED",
            "MATTER_CLOSING_BLOCKED",
            "BROWSER_SELECTION_REQUIRED",
            "BROWSER_ATTACH_SCOPE_CHANGED",
            "BROWSER_ATTACH_SELECTION_EXPIRED",
            "CONVERSATION_RUNTIME_LOCKED",
            "HANDOFF_FAILED",
        ] {
            assert_eq!(submit_input_error_code(code), code, "code={code}");
        }
        assert_eq!(
            submit_input_error_code("runtime_attachment_unsupported"),
            "RUNTIME_ATTACHMENT_UNSUPPORTED"
        );
        assert_eq!(
            submit_input_error_code("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED"),
            "RUNTIME_ATTACHMENT_UNSUPPORTED"
        );
        assert_eq!(
            submit_input_error_code("unclassified_internal_panic"),
            "INPUT_SUBMISSION_FAILED"
        );
    }

    #[tokio::test]
    async fn rpc_handlers_return_exact_validation_and_domain_codes() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let cancel = CancellationToken::new();
        let engine = Arc::new(CoreEngine::new(config, cancel.clone(), None).unwrap());
        let ctx = engine.context_for_client(1);

        let created = handle_create(
            &ctx,
            json!({ "path": workspace.path().to_string_lossy(), "displayName": "Item331" }),
        )
        .await
        .unwrap();
        assert_eq!(created["ok"], true, "{created}");
        let ws = created["workspaceId"].as_str().unwrap();

        // Invalid runtimeBinding in setConversationRuntime returns invalid_runtime_binding (not INVALID_INPUT)
        let bad_binding = handle_set_conversation_runtime(
            &ctx,
            json!({
                "workspaceId": ws,
                "runtimeBinding": { "kind": "acp", "model": "bad;shell" }
            }),
        )
        .unwrap();
        assert_eq!(bad_binding["ok"], false);
        assert_eq!(bad_binding["code"], "invalid_runtime_binding");

        // Invalid runtimeOverride in submitInput returns invalid_runtime_binding (not INVALID_INPUT)
        let bad_override = handle_submit_input(
            &ctx,
            json!({
                "workspaceId": ws,
                "text": "hello",
                "runtimeOverride": { "kind": "codex", "model": "a/../b" }
            }),
        )
        .unwrap();
        assert_eq!(bad_override["ok"], false);
        assert_eq!(bad_override["code"], "invalid_runtime_binding");

        // Empty text in submitInput preserves EMPTY_INPUT (not swallowed into INVALID_INPUT)
        let empty = handle_submit_input(
            &ctx,
            json!({
                "workspaceId": ws,
                "text": "   ",
            }),
        )
        .unwrap();
        assert_eq!(empty["ok"], false);
        assert_eq!(empty["code"], "EMPTY_INPUT");

        cancel.cancel();
    }
}
