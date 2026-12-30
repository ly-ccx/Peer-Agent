//! Project Agent Bot read/projection RPC handlers:
//! - `project.bot.list`
//! - `project.bot.listAttention`
//! - `project.bot.get`
//! - `project.bot.listObligationGrants`
//! - `project.bot.readConversation`
//! - `project.bot.listSessions`
//! - `project.bot.getSession`

use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    ListSessionsQuery, ReadConversationOptions, SessionSupervisor, get_session_projected,
    is_valid_workspace_id, list_persisted_obligation_grants_enriched,
    list_sessions_with_matter_owners,
};
use serde_json::{Value, json};

// Projection may outlive its requester. Only the receiver is allowed to
// reconcile subscriptions, and only while its original deadline is current.
pub(crate) struct Observation {
    reply: Value,
    keep: Option<Vec<String>>,
    attention: Vec<(String, Option<String>)>,
}
impl Observation {
    pub(crate) fn plain(reply: Value) -> Self {
        Self {
            reply,
            keep: None,
            attention: vec![],
        }
    }
    pub(crate) fn adopt(
        self,
        ctx: &ServerContext,
        until: std::time::Instant,
    ) -> Result<Value, RpcError> {
        if std::time::Instant::now() >= until {
            return Err(crate::project_io::busy());
        }
        if let Some(ids) = self.keep {
            ctx.project_host.retain_attention_expiries(&ids)
        }
        for (workspace, expiration) in self.attention {
            ctx.project_host
                .observe_attention_expiry(&workspace, expiration.as_deref());
        }
        Ok(self.reply)
    }
}

pub fn handle_bot_list(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let until = peer_store::ReadDeadline::after(std::time::Duration::from_secs(5));
    let _deadline = peer_store::ReadDeadline::enter(until);
    prepare_list(ctx, params)?.adopt(ctx, until)
}
pub(crate) fn prepare_list(ctx: &ServerContext, params: Value) -> Result<Observation, RpcError> {
    let query = params.get("query").and_then(Value::as_str);
    let needs_you_only = params.get("needsYouOnly").and_then(Value::as_bool) == Some(true);
    let data_home = &ctx.config.data_home;
    if params["initialRoster"] == true && query.is_none() && !needs_you_only {
        let (items, isolated) = ctx
            .project_host
            .host()
            .directory()
            .initial_roster()
            .map_err(|e| RpcError::internal_error(e.code))?;
        return Ok(Observation::plain(
            json!({"ok":true,"items":items,"initialRoster":true,"isolatedProjects":isolated}),
        ));
    }
    let sessions_by_ws = SessionSupervisor::new(data_home, None)
        .checked_bot_sessions(None)
        .map_err(crate::vnext_projection::live::map_roster_error)?;
    let (items, isolated) = ctx
        .project_host
        .host()
        .directory()
        .query_items_checked(&sessions_by_ws, query, needs_you_only)
        .map_err(|e| RpcError::internal_error(e.code))?;
    let has_query = query.is_some_and(|q| !q.trim().is_empty());
    let keep = (isolated == 0 && !has_query && !needs_you_only)
        .then(|| items.iter().map(|i| i.workspace_id.clone()).collect());
    let attention = items
        .iter()
        // An unavailable preview cannot clear an existing attention timer.
        .filter(|item| {
            item.state.agent_status.as_deref()
                != Some(peer_contract::common::BotListItem::HISTORY_UNAVAILABLE)
        })
        .map(|item| {
            (
                item.workspace_id.clone(),
                item.state.attention_expires_at.clone(),
            )
        })
        .collect();
    Ok(Observation {
        reply: json!({ "ok":true,"items":items }),
        keep,
        attention,
    })
}

pub fn handle_bot_list_attention(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = match params.get("workspaceId") {
        None => None,
        Some(v) => {
            let Some(ws) = v.as_str() else {
                return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
            };
            Some(ws)
        }
    };
    let data_home = &ctx.config.data_home;
    let sessions_by_ws = SessionSupervisor::new(data_home, None)
        .checked_bot_sessions(None)
        .map_err(crate::vnext_projection::live::map_roster_error)?;
    match ctx
        .project_host
        .host()
        .directory()
        .list_attention(workspace_id, &sessions_by_ws)
    {
        Ok(items) => {
            let mut earliest: std::collections::HashMap<String, (i64, String)> =
                std::collections::HashMap::new();
            for item in &items {
                if let Some(exp) = item.expires_at.as_deref()
                    && let Some(ms) = peer_project_agent::parse_iso_ms(exp)
                {
                    let replace = earliest
                        .get(&item.workspace_id)
                        .is_none_or(|(prev_ms, _)| ms < *prev_ms);
                    if replace {
                        earliest.insert(item.workspace_id.clone(), (ms, exp.to_owned()));
                    }
                }
            }
            for (ws, (_, exp)) in earliest {
                ctx.project_host.observe_attention_expiry(&ws, Some(&exp));
            }
            Ok(json!({ "ok": true, "items": items }))
        }
        Err(err) => Ok(json!({ "ok": false, "code": err.code })),
    }
}

pub fn handle_bot_get(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let until = peer_store::ReadDeadline::after(std::time::Duration::from_secs(5));
    let _deadline = peer_store::ReadDeadline::enter(until);
    prepare_get(ctx, params)?.adopt(ctx, until)
}
pub(crate) fn prepare_get(ctx: &ServerContext, params: Value) -> Result<Observation, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let data_home = &ctx.config.data_home;
    let sessions_by_ws = SessionSupervisor::new(data_home, None)
        .checked_bot_sessions(Some(workspace_id))
        .map_err(crate::vnext_projection::live::map_roster_error)?;
    match ctx
        .project_host
        .host()
        .directory()
        .get_bot(workspace_id, &sessions_by_ws)
    {
        Ok(detail) => {
            let attention = vec![(
                detail.item.workspace_id.clone(),
                detail.item.state.attention_expires_at.clone(),
            )];
            let path_exists =
                !detail.path.is_empty() && std::path::Path::new(&detail.path).is_dir();
            let (model_options, model_views) = crate::model_routing_rpc::project_bot_model_controls(
                ctx,
                detail.item.profile.model_policy.as_ref(),
            );
            Ok(Observation {
                attention,
                keep: None,
                reply: json!({
                    "ok": true,
                    "item": detail.item,
                    "path": detail.path,
                    "pathExists": path_exists,
                    "profile": detail.profile,
                    "modelOptions": model_options,
                    "modelViews": model_views,
                }),
            })
        }
        Err(err) => Ok(Observation::plain(json!({ "ok": false, "code": err.code }))),
    }
}

pub fn handle_bot_list_obligation_grants(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let parent_conversation_id = params.get("parentConversationId").and_then(Value::as_str);
    let parent_hash = parent_conversation_id
        .filter(|s| !s.is_empty())
        .map(|s| peer_project_agent::sha256_hex(s.as_bytes())[..12].to_owned());
    let recovery = ctx.project_host.read_recovery_status(workspace_id);
    let recovery_code = recovery
        .as_ref()
        .and_then(|r| r.get("error").or_else(|| r.get("code")))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let recovery_phase = recovery
        .as_ref()
        .and_then(|r| r.get("phase"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let writer = if let Some(ref code) = recovery_code {
        crate::obligation_log::append_obligation_log(
            &ctx.config.data_home,
            &json!({
                "event": "recovery",
                "workspaceId": workspace_id,
                "code": code,
                "phase": recovery_phase,
            }),
        );
        json!({ "ok": false, "code": code })
    } else {
        json!({ "ok": true })
    };
    let binding = if ctx.project_host.is_enabled() {
        "registered"
    } else {
        "absent"
    };
    let mut res = list_persisted_obligation_grants_enriched(
        &ctx.config.data_home,
        workspace_id,
        parent_conversation_id,
    );
    if res["ok"] == true {
        let count = res["grants"].as_array().map(Vec::len).unwrap_or(0);
        let raw_count = res["rawCount"].as_u64().unwrap_or(count as u64);
        let reasons = res["reasons"].clone();
        crate::obligation_log::append_obligation_log(
            &ctx.config.data_home,
            &json!({
                "event": "list",
                "workspaceId": workspace_id,
                "runtime": recovery_code.as_deref().unwrap_or("ready"),
                "binding": binding,
                "raw": raw_count,
                "count": count,
                "parent": parent_hash,
                "reason": reasons,
                "code": Value::Null,
            }),
        );
        res["writer"] = writer;
    } else {
        let code = res["code"]
            .as_str()
            .unwrap_or("obligation_store_unreadable")
            .to_owned();
        let cause = res["cause"].as_str().unwrap_or(&code).to_owned();
        crate::obligation_log::append_obligation_log(
            &ctx.config.data_home,
            &json!({
                "event": "list",
                "workspaceId": workspace_id,
                "runtime": recovery_code.as_deref().unwrap_or("ready"),
                "binding": binding,
                "raw": 0,
                "count": 0,
                "parent": parent_hash,
                "code": code,
                "reason": [cause],
            }),
        );
    }
    Ok(res)
}

fn is_hex_sha256(val: &str) -> bool {
    val.len() == 64 && val.bytes().all(|b| b.is_ascii_hexdigit())
}

fn strip_inline_image_blobs(page: &mut Value) {
    let Some(messages) = page.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in messages {
        let Some(attachments) = msg.get_mut("attachments").and_then(Value::as_array_mut) else {
            continue;
        };
        for att in attachments {
            if let Some(obj) = att.as_object_mut()
                && obj.get("kind").and_then(Value::as_str) == Some("image")
                && obj
                    .get("blobDigest")
                    .and_then(Value::as_str)
                    .is_some_and(is_hex_sha256)
            {
                obj.remove("dataUrl");
                obj.remove("filePath");
            }
        }
    }
}

fn is_uuid_v4(s: &str) -> bool {
    uuid::Uuid::parse_str(s)
        .ok()
        .is_some_and(|u| u.get_version_num() == 4)
}

fn project_global_concierge_steps(messages: &[Value], message_id: &str) -> Option<Vec<Value>> {
    let reply = messages.iter().find(|m| {
        m["id"].as_str() == Some(message_id) && m["kind"].as_str() == Some("agent_reply")
    })?;
    let turn_id = reply["turnId"].as_str()?;
    let turn = messages
        .iter()
        .find(|m| m["id"].as_str() == Some(turn_id) && m["kind"].as_str() == Some("agent_turn"))?;
    let rounds = turn["rounds"].as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut steps = Vec::new();
    for round in rounds {
        let Some(calls) = round["toolCalls"].as_array() else {
            continue;
        };
        for call in calls {
            let name = call["name"].as_str().unwrap_or("");
            let expected_cap = match name {
                "list_project_bots" => "local.project.concierge.list",
                "inspect_project_bot" => "local.project.concierge.inspect",
                "create_project_bot" => "local.project.concierge.create",
                "peer_control_global_bot_create" => "local.peer_control.global_bot_create",
                _ => continue,
            };
            if call["capabilityId"].as_str() != Some(expected_cap) {
                continue;
            }
            let Some(tool_call_id) = call["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            if !seen.insert(tool_call_id.to_owned()) {
                continue;
            }
            let output = &call["result"];
            if output.is_null() {
                continue;
            }
            let effect_status = call["effectStatus"].as_str().unwrap_or("");
            let admitted = effect_status == "success";
            let already_bound = admitted
                && output["ok"] == false
                && output["code"].as_str() == Some("ALREADY_BOUND");
            let status = if matches!(effect_status, "denied" | "cancelled") {
                "skipped"
            } else if admitted && (output["ok"] == true || already_bound) {
                "succeeded"
            } else {
                "failed"
            };
            let mut step = json!({
                "toolCallId": tool_call_id,
                "tool": name,
                "action": "run_tool",
                "status": status,
            });
            if let (Some(start), Some(end)) =
                (call["startedAtMs"].as_i64(), call["endedAtMs"].as_i64())
                && end >= start
            {
                step["durationMs"] = json!(end - start);
            }
            let evidence_ref = call["evidenceRef"].as_str().filter(|s| !s.is_empty());
            if let Some(ev) = evidence_ref {
                step["evidenceRef"] = json!(ev);
            }
            let is_creation = matches!(
                expected_cap,
                "local.project.concierge.create" | "local.peer_control.global_bot_create"
            );
            if is_creation
                && evidence_ref.is_some()
                && status == "succeeded"
                && let Some(dest_ws) = output["workspaceId"].as_str().filter(|s| is_uuid_v4(s))
                && let Some(display_name) = output["displayName"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
            {
                step["destination"] = json!({
                    "workspaceId": dest_ws,
                    "displayName": display_name,
                    "alreadyBound": already_bound,
                });
            }
            steps.push(step);
        }
    }
    Some(steps)
}

fn remove_delivered_pending(page: &mut Value) {
    let delivered: std::collections::HashSet<String> = page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            row["id"]
                .as_str()?
                .strip_prefix("input-")
                .map(str::to_owned)
        })
        .collect();
    if let Some(pending) = page.get_mut("pendingInputs").and_then(Value::as_array_mut) {
        let before = pending.len();
        pending.retain(|row| {
            row["inputId"]
                .as_str()
                .is_none_or(|id| !delivered.contains(id))
        });
        let removed = (before - pending.len()) as u64;
        if let Some(total) = page["pendingInputsTotal"].as_u64() {
            page["pendingInputsTotal"] = json!(total.saturating_sub(removed));
        }
    }
}

pub(crate) fn is_physical_matter(ctx: &ServerContext, workspace: &str, id: &str) -> bool {
    if !is_valid_workspace_id(id) {
        return false;
    }
    let host = ctx.project_host.host();
    if host
        .conversations()
        .read_metadata(id)
        .ok()
        .and_then(|r| r.metadata)
        .is_some_and(|m| m["role"] == "matter_thread")
    {
        return true;
    }
    use peer_store::matter::v10::legacy_archive::{
        ArchiveRecordKind, ArchiveScope, LegacyArchiveReader,
    };
    let Some(bot_id) = host
        .profiles()
        .read(workspace)
        .and_then(|p| p.registration_id)
    else {
        return false;
    };
    LegacyArchiveReader::open_read_only(
        &ctx.config.data_home.join("project-runtime/legacy_archive"),
    )
    .is_ok_and(|reader| {
        reader
            .locate_archived_artifact(
                &ArchiveScope {
                    workspace_id: workspace.into(),
                    bot_id,
                },
                ArchiveRecordKind::MatterThread,
                id,
            )
            .is_ok()
    })
}

pub fn handle_bot_read_conversation(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let conversation_id = match params.get("conversationId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if is_valid_workspace_id(id) && params["matterId"].is_null() => {
            Some(id.as_str())
        }
        _ => return Ok(json!({"ok":false,"code":"INVALID_INPUT"})),
    };
    if !params["matterId"].is_null() && !params["matterId"].is_string() {
        return Ok(json!({"ok":false,"code":"INVALID_INPUT"}));
    }
    if let Some(id) = params["matterId"]
        .as_str()
        .or_else(|| conversation_id.filter(|id| is_physical_matter(ctx, workspace_id, id)))
    {
        if !is_valid_workspace_id(workspace_id) || id.is_empty() {
            return Ok(json!({"ok":false,"code":"INVALID_INPUT"}));
        }
        let limit = params["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
        return Ok(
            peer_project_agent::matter::MatterService::new(&ctx.config.data_home)
                .thread_history(workspace_id, id, params["before"].as_str(), limit)
                .unwrap_or_else(crate::project_matter::error),
        );
    }
    if let Some(fragment) = params.get("fragmentFor").filter(|v| !v.is_null()) {
        let message = fragment
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 200);
        let offset = params
            .get("fragmentByteOffset")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        if params["view"] != "interactions"
            || message.is_none()
            || offset.is_none()
            || !params["processFor"].is_null()
        {
            return Ok(json!({"ok": false, "code":"INVALID_INPUT"}));
        }
        return Ok(
            match ctx
                .project_host
                .host()
                .directory()
                .read_scoped_interaction_fragment(
                    workspace_id,
                    conversation_id,
                    message.unwrap(),
                    params["fragmentAttachmentId"].as_str(),
                    params["fragmentField"].as_str(),
                    offset.unwrap(),
                ) {
                Ok(fragment) => json!({"ok":true, "fragment":fragment}),
                Err(error) => json!({"ok":false, "code":error.code}),
            },
        );
    }
    let process_for = match params.get("processFor").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => {
            let Some(s) = v.as_str() else {
                return Ok(json!({ "ok": false, "code": "INVALID_INPUT" }));
            };
            Some(s.to_owned())
        }
    };
    let source_version = match params.get("sourceVersion").filter(|v| !v.is_null()) {
        None => None,
        Some(value) => {
            let Some(version) = value.as_str().filter(|v| !v.is_empty() && v.len() <= 512) else {
                return Ok(json!({ "ok": false, "code": "INVALID_INPUT" }));
            };
            Some(version.to_owned())
        }
    };
    let delta_cursor = match params.get("deltaCursor").filter(|v| !v.is_null()) {
        None => None,
        Some(value) => {
            let Some(cursor) = value.as_str().filter(|v| {
                !v.is_empty()
                    && v.len() <= 512
                    && source_version.is_some()
                    && params["before"].is_null()
            }) else {
                return Ok(json!({ "ok": false, "code": "INVALID_INPUT" }));
            };
            Some(cursor.to_owned())
        }
    };
    let host = ctx.project_host.host();
    let include_quiet_feed = params["includeQuietFeed"] == true
        && params["view"] == "interactions"
        && process_for.is_none()
        && params["matterId"].is_null()
        && params["detached"] != true
        && host
            .profiles()
            .read(workspace_id)
            .is_some_and(|p| host.directory().quiet_feed_allowed(&p, conversation_id));
    let opts = ReadConversationOptions {
        include_quiet_feed,
        conversation_id: conversation_id.map(str::to_owned),
        source_version,
        delta_cursor,
        accept_fragments: params["acceptFragments"].as_bool() == Some(true),
        limit: params
            .get("limit")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok()),
        before: params
            .get("before")
            .and_then(Value::as_str)
            .map(str::to_owned),
        kinds: params.get("kinds").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        }),
        latest: params.get("latest").and_then(Value::as_bool) == Some(true),
        presentation_only: params.get("presentationOnly").and_then(Value::as_bool) == Some(true),
        process_for,
        view: params
            .get("view")
            .and_then(Value::as_str)
            .map(str::to_owned),
    };
    let mut raw = Default::default();
    let mut page = host
        .directory()
        .read_conversation_with_turns(workspace_id, &opts, &mut raw);
    if include_quiet_feed && page["ok"] == true {
        use peer_project_agent::quiet_feed::{QuietFeedProjector, project_quiet_feed};
        let feed = project_quiet_feed(
            QuietFeedProjector {
                data_home: &ctx.config.data_home,
                host,
                workspace_id,
            },
            &raw,
            opts.before.is_none(),
        );
        if params["quietFeedVersion"] == feed.feed_version {
            page["quietFeedStatus"] = json!("unchanged");
        } else {
            page["quietFeedStatus"] = json!("full");
            page["quietFeed"] = json!(feed);
        }
    }
    if opts.view.as_deref() == Some("interactions")
        && opts.before.is_none()
        && page["code"] != "NOT_FOUND"
    {
        let host = ctx.project_host.host();
        let thread = conversation_id
            .and_then(|id| {
                let profile = host.profiles().read(workspace_id)?;
                (profile.agent_conversation_id.as_deref() != Some(id)).then(|| {
                    peer_project_agent::matter::ConversationThreadTarget::Direct(id.to_owned())
                })
            })
            .unwrap_or_default();
        if let Some(blocker) = ctx
            .project_host
            .input_delivery_blocker_for(workspace_id, &thread)
            && (blocker.held_by_other_host || page["deliveryBlocker"].is_null())
        {
            page["deliveryBlocker"] = json!(blocker);
        }
        if page["ok"] == true {
            match host.direct_thread_projection(workspace_id, conversation_id) {
                Ok(projection) => page["threadRuntime"] = projection,
                Err(error) => {
                    page["threadRuntime"] =
                        json!({"runtimeState":"unavailable","runtimeDiagnostic":error.code})
                }
            }
        }
    }
    if page["logicalConversationId"].is_null() {
        remove_delivered_pending(&mut page);
    }
    if page["ok"] == true {
        strip_inline_image_blobs(&mut page);
        if opts.process_for.is_some()
            && let Some(rounds) = page["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["kind"] == "agent_turn"))
                .and_then(|m| m["rounds"].as_array())
        {
            page["segments"] = json!(peer_project_agent::runner::process_previews(rounds));
        }
        if let Some(ref msg_id) = opts.process_for
            && host
                .profiles()
                .read(workspace_id)
                .is_some_and(|p| p.is_global())
            && let Some(messages) = page["messages"].as_array()
            && let Some(steps) = project_global_concierge_steps(messages, msg_id)
        {
            page["conciergeSteps"] = Value::Array(steps);
        }
    }
    Ok(page)
}

pub fn handle_bot_read_quiet_item_detail(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let ws = params["workspaceId"].as_str().unwrap_or_default();
    use peer_protocol::quiet_feed::{QuietInspectTarget, QuietItemDetail};
    // A mail: link can name a delivery alone. The scoped single-ID lookup
    // accepts either ID, so also check the returned delivery for this spelling.
    let raw = &params["target"];
    let delivery_only = (raw["kind"] == "cross_bot_mail" && raw.get("messageId").is_none())
        .then(|| raw["deliveryId"].as_str())
        .flatten();
    let target = match delivery_only {
        Some(id) => Some(QuietInspectTarget::CrossBotMail {
            message_id: id.to_owned(),
            delivery_id: None,
        }),
        None => serde_json::from_value(raw.clone()).ok(),
    };
    let detail = target
        .and_then(|target| {
            peer_project_agent::quiet_feed::read_quiet_item_detail(
                &ctx.config.data_home,
                ctx.project_host.host(),
                ws,
                &target,
            )
            .ok()
        })
        .filter(|detail| {
            delivery_only.is_none_or(|id| {
                matches!(detail,
            QuietItemDetail::CrossBotMail { delivery_id, .. } if delivery_id == id)
            })
        });
    Ok(match detail {
        Some(value) => json!({"ok":true,"detail":value}),
        None => json!({"ok":false,"code":"NOT_FOUND"}),
    })
}
pub fn handle_bot_list_sessions(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let work_id = params
        .get("workId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let session_ids: Option<Vec<String>> =
        params
            .get("sessionIds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
    let status = params
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let scope = params
        .get("scope")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let category = params
        .get("category")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let search_query = params
        .get("query")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let cursor = params
        .get("cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok());

    let paged = list_sessions_with_matter_owners(
        &ctx.config.data_home,
        &ListSessionsQuery {
            workspace_id,
            work_id,
            session_ids: session_ids.as_deref(),
            status,
            scope,
            category,
            search_query,
            cursor,
            limit,
        },
        params["foldMatterOwners"] == true,
    );
    Ok(json!({
        "ok": true,
        "sessions": paged.sessions,
        "totalCount": paged.total_count,
        "nextCursor": paged.next_cursor,
    }))
}

pub fn handle_bot_get_session(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let detail = params.get("detail").and_then(Value::as_str);
    match get_session_projected(&ctx.config.data_home, session_id, detail) {
        Some(session) => Ok(json!({ "ok": true, "session": session })),
        None => Ok(json!({ "ok": false, "code": "NOT_FOUND" })),
    }
}

pub fn handle_coordination_log(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let Ok(query) = serde_json::from_value::<peer_protocol::CoordinationLogQuery>(params) else {
        return Ok(json!({"ok":false,"code":"coordination_query_invalid"}));
    };
    Ok(
        match peer_project_agent::coordination_log(&ctx.config.data_home, &query) {
            Ok(page) => json!(page),
            Err(error) => json!({"ok":false,"code":error.code}),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_project_agent::ProjectAgentActivity;

    fn history(
        home: &std::path::Path,
        repo: &std::path::Path,
        rows: &[Value],
    ) -> (String, String, impl Fn(&str) -> String) {
        use peer_project_agent::{BotProfileStore, CreateBotProfile, ProjectRegistry};
        use peer_store::matter::{
            MatterStore,
            v10::{LegacyAnchorResolution, MatterKernelV10, cutover::OfflineIsolation},
        };
        use std::io::Write;
        let w = ProjectRegistry::new(home)
            .register(&repo.to_string_lossy(), None)
            .unwrap()
            .workspace_id;
        let (profile, _) = BotProfileStore::new(home)
            .create(&CreateBotProfile {
                workspace_id: &w,
                display_name: "Bot",
                managed: false,
                agent_conversation_id: "root",
                avatar_salt: "",
            })
            .unwrap();
        let bot = profile.registration_id.unwrap();
        peer_store::ConversationStore::new(home)
            .create_project_conversation(
                &peer_store::NewProjectConversation {
                    id: Some("root"),
                    title: "History",
                    workspace_id: &w,
                    workspace_path: repo.to_str(),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: "2026-12-11T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let mut out = std::fs::File::create(home.join("conversations/root.jsonl")).unwrap();
        for row in rows {
            writeln!(out, "{row}").unwrap();
        }
        drop(out);
        MatterStore::new(home).create_legacy_fixture().unwrap();
        let guard = OfflineIsolation::acquire(home, true, true, true).unwrap();
        peer_project_agent::vnext::offline::migrate(&guard).unwrap();
        drop(guard);
        let k = MatterKernelV10::open_live(home).unwrap();
        let l = k.logical_for_bot(&w, &bot).unwrap().unwrap();
        (w.clone(), l, move |id| {
            let LegacyAnchorResolution::Resolved {
                deterministic_message_id,
                ..
            } = k.resolve_legacy_anchor(&w, &bot, "root", id, None).unwrap()
            else {
                panic!("missing {id}")
            };
            deterministic_message_id
        })
    }

    #[tokio::test]
    async fn matter_failure_receipt_preserves_navigation_and_diagnostic_in_public_conversation() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let at = "2026-12-11T00:00:00.000Z";
        let card = json!({
            "cardId":"receipt", "kind":"matter_run_failure", "matterId":"matter-10", "number":10,
            "title":"Fix the filter", "transition":"failed", "failureStage":"preflight",
            "failureReasonCode":"parent_conversation_owner_mismatch",
            "failureCode":"runtime_checkout_unverified",
        });
        let (workspace, conv, _) = history(
            home.path(),
            repo.path(),
            &[json!({
                "id":"receipt", "role":"assistant", "kind":"system_card", "card":"matter_run_failure",
                "content":"", "cards":[card], "createdAt":at,
            })],
        );
        let config = crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let result = handle_bot_read_conversation(
            &ctx,
            json!({
                "workspaceId":workspace,"conversationId":conv,"view":"interactions",
                "presentationOnly":true,"acceptFragments":true,"limit":50,
            }),
        )
        .unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["messages"][0]["cards"][0], card);
    }

    #[tokio::test]
    async fn interaction_rpc_preserves_distinct_failures_and_pages_before_legacy_members() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let at = "2026-12-11T00:00:00.000Z";
        let mut rows = vec![];
        let mut append = |row| rows.push(row);
        let fallback = |id, code| {
            json!({
                "id": id, "kind":"system_card", "role": "assistant", "card":"agent_unavailable",
                "replyTo":["input-a"], "cards":[{"kind":"agent_unavailable","cardId":id}],
                "meta":{"errorCode":code}, "createdAt":at, "content":"fixture",
            })
        };
        append(
            json!({"id":"input-a","kind":"user_input","role":"user","createdAt":at,"content":"fixture"}),
        );
        append(fallback("old-duplicate", "BACKGROUND_VERSION_CHANGED"));
        append(fallback("new-duplicate", "BACKGROUND_VERSION_CHANGED"));
        append(fallback("other-error", "MODEL_UNAVAILABLE"));
        append(
            json!({"id":"input-b","kind":"user_input","role":"user","createdAt":at,"content":"fixture"}),
        );
        append(fallback("new-run", "BACKGROUND_VERSION_CHANGED"));
        let (workspace, conv, anchor) = history(home.path(), repo.path(), &rows);
        let config = crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let read =
            |limit, before: Option<&str>| {
                let mut result = handle_bot_read_conversation(&ctx, json!({
                "workspaceId":workspace,"conversationId":conv, "view":"interactions",
                "presentationOnly":true,"acceptFragments":true,"limit":limit,"before":before,
            })).unwrap();
                assert_eq!(result["ok"], true, "{result}");
                result["messages"].take()
            };
        let rows = read(50, None);
        assert_eq!(
            rows.as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                anchor("input-a"),
                anchor("new-duplicate"),
                anchor("other-error"),
                anchor("input-b"),
                anchor("new-run")
            ]
        );
        assert_eq!(rows[1]["meta"]["collapsedDuplicates"]["count"], 2);
        assert!(rows[4]["meta"]["collapsedDuplicates"].is_null());
        assert_eq!(
            read(1, Some(&anchor("old-duplicate")))[0]["id"],
            anchor("input-a")
        );
        engine.shutdown_and_drain().await;
    }

    #[tokio::test]
    async fn archive_never_subscribes_to_live_activity_or_creates_missing_threads() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let config = crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let host = ctx.project_host.host();
        let (workspace, profile) = host.bind_workspace(repo.path(), Some("Bot")).unwrap();
        let ws = workspace.workspace_id;
        let main_conv = profile.agent_conversation_id.unwrap();
        let matter_a = "matter-a".to_owned();
        let matter_b = "matter-b".to_owned();
        use peer_store::matter::v10::legacy_archive::{
            ArchiveEntry, ArchiveRecordKind, ArchiveScope,
        };
        use sha2::{Digest, Sha256};
        let dir = home.path().join("project-runtime/legacy_archive");
        std::fs::create_dir_all(&dir).unwrap();
        let bytes = br#"{"id":"old","content":"archived reply","kind":"agent_reply"}"#;
        let digest = format!("{:x}", Sha256::digest(bytes));
        std::fs::write(dir.join(&digest), bytes).unwrap();
        let entry = ArchiveEntry {
            scope: ArchiveScope {
                workspace_id: ws.clone(),
                bot_id: profile.registration_id.unwrap(),
            },
            kind: ArchiveRecordKind::MatterThread,
            legacy_key: matter_a.clone(),
            citation: "old".into(),
            summary: String::new(),
            digest: digest.clone(),
            bytes: bytes.len() as u64,
            line_boundary: 0,
            chunks: vec![],
            generation: 1,
            authorized: true,
        };
        std::fs::write(
            dir.join("catalog.json"),
            serde_json::to_vec(&[entry]).unwrap(),
        )
        .unwrap();

        let mk_activity =
            |conv: &str, turn: &str, phase: &str, started_at: &str| ProjectAgentActivity {
                runtime_context_usage: None,
                reported_usage: None,
                usage: None,
                workspace_id: ws.clone(),
                conversation_id: conv.into(),
                turn_id: turn.into(),
                work_id: None,
                revision: 2,
                started_at: started_at.into(),
                finished_at: None,
                reply_to: vec![],
                phase: phase.into(),
                reply_text: String::new(),
                segments: vec![],
                model_spans: vec![],
                prior_work_trace: None,
            };

        // Start Matter A review first, then start concurrent main chat and Matter B turns so `latest` moves away.
        host.runner().seed_activity_for_test(mk_activity(
            &matter_a,
            "turn-review-a",
            "tool",
            "2026-12-13T10:00:00.000Z",
        ));
        host.runner().seed_activity_for_test(mk_activity(
            &main_conv,
            "turn-main",
            "thinking",
            "2026-12-13T10:00:02.000Z",
        ));
        host.runner().seed_activity_for_test(mk_activity(
            &matter_b,
            "turn-review-b",
            "responding",
            "2026-12-13T10:00:04.000Z",
        ));

        let read_a = handle_bot_read_conversation(
            &ctx,
            json!({ "workspaceId": ws, "matterId": matter_a, "limit": 30 }),
        )
        .unwrap();
        assert_eq!(read_a["ok"], true, "{read_a}");
        assert_eq!(read_a["messages"][0]["id"], "old");
        assert!(read_a.get("activity").is_none());
        assert!(read_a.get("pendingInputs").is_none());
        assert_eq!(
            handle_bot_read_conversation(&ctx, json!({"workspaceId":ws,"conversationId":matter_a}))
                .unwrap(),
            read_a
        );
        assert_eq!(
            crate::project_bot_live::handle_submit_input(
                &ctx,
                json!({"workspaceId":ws,"conversationId":matter_a,"text":"no"})
            )
            .unwrap()["code"],
            "UPGRADE_REQUIRED"
        );
        assert_eq!(std::fs::read(dir.join(digest)).unwrap(), bytes);
        let read_b = handle_bot_read_conversation(
            &ctx,
            json!({ "workspaceId": ws, "matterId": matter_b, "limit": 30 }),
        )
        .unwrap();
        assert_eq!(read_b["code"], "HistoricalSourceUnavailable");
        for id in [matter_a, matter_b] {
            assert!(
                !home
                    .path()
                    .join("conversations")
                    .join(format!("{id}.jsonl"))
                    .exists()
            );
        }
        engine.shutdown_and_drain().await;
    }
}

#[cfg(test)]
mod quiet_tests {
    use super::*;
    #[tokio::test]
    async fn projection_opt_in_unchanged_and_detail_scope() {
        let home = tempfile::tempdir().unwrap();
        crate::project_host::seed_injected_model(home.path());
        let repo = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let config = crate::CoreServerConfig::new("test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let host = ctx.project_host.host();
        let (ws, profile) = host.bind_workspace(repo.path(), Some("Bot")).unwrap();
        let (denied, _) = host.bind_workspace(other.path(), Some("Other")).unwrap();
        use peer_store::matter::v10 as db;
        let conv = host.logical_main(&profile).unwrap();
        let bot = profile.registration_id.unwrap();
        let w = &ws.workspace_id;
        host.ensure_lease(w).unwrap();
        let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
        let fence = db::Fence {
            workspace: w,
            owner: host.host_id(),
            generation: k.workspace_writer_state(w).unwrap().unwrap().generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let generation = k.foreground_head(w, &bot, &conv).unwrap().generation;
        let db::BackgroundClaim::New { attempt, turn } = k
            .claim_background(
                fence,
                &bot,
                &conv,
                generation,
                &["quiet".into()],
                &"b".repeat(64),
                None,
            )
            .unwrap()
        else {
            panic!()
        };
        let c = db::ForegroundExecution {
            fence,
            bot: &bot,
            logical: &conv,
            generation,
            attempt: &attempt,
            turn: &turn,
            lease_generation: 1,
        };
        let at = chrono::Utc::now().to_rfc3339();
        k.record_foreground_execution(c,&json!({"id":turn,"turnId":turn,"role":"assistant","kind":"agent_turn","turnKind":"wake","createdAt":at,"content":"","quietSummary":{"schemaVersion":peer_protocol::quiet_feed::QUIET_FEED_SCHEMA_VERSION,"disposition":"quiet_settled","durationMs":1,"commandCount":0,"toolCount":0,"triggerKind":"timer"}}),&[]).unwrap();
        k.end_background(c, db::BackgroundEnd::Silent).unwrap();
        host.submit_user_input(w, "user", "hello", None).unwrap();
        let mut params = json!({"workspaceId":ws.workspace_id,"view":"interactions","presentationOnly":true,"conversationId":conv});
        let read = |p: &Value| handle_bot_read_conversation(&ctx, p.clone()).unwrap();
        let old = read(&params);
        params["includeQuietFeed"] = json!(false);
        assert_eq!(read(&params), old);
        assert!(old.get("quietFeed").is_none());
        params["includeQuietFeed"] = json!(true);
        let full = read(&params);
        assert_eq!(full["messages"], old["messages"]);
        assert_eq!(full["quietFeedStatus"], "full", "{full}");
        assert_eq!(
            full["quietFeed"]["items"][0]["payload"]["turnId"], turn,
            "{full}"
        );
        params["quietFeedVersion"] = full["quietFeed"]["feedVersion"].clone();
        let unchanged = read(&params);
        assert_eq!(unchanged["quietFeedStatus"], "unchanged");
        assert!(unchanged.get("quietFeed").is_none());
        let detail = |id: &str| {
            handle_bot_read_quiet_item_detail(
                &ctx,
                json!({"workspaceId":id,"target":full["quietFeed"]["items"][0]["inspectTarget"]}),
            )
            .unwrap()
        };
        assert_eq!(detail(&ws.workspace_id)["ok"], true);
        assert_eq!(detail(&denied.workspace_id)["code"], "NOT_FOUND");
        params["quietFeedVersion"] = Value::Null;
        params["detached"] = json!(true);
        assert!(read(&params).get("quietFeedStatus").is_none());
        params["detached"] = json!(false);
        for id in [
            "historical",
            "handoff-active",
            &host
                .profiles()
                .read(&denied.workspace_id)
                .unwrap()
                .agent_conversation_id
                .unwrap(),
        ] {
            params["conversationId"] = json!(id);
            assert!(read(&params).get("quietFeedStatus").is_none());
        }
        for target in [json!(conv), Value::Null] {
            params["conversationId"] = target;
            assert_eq!(read(&params)["quietFeedStatus"], "full", "{params}");
        }
        params["conversationId"] = Value::Null;
        params["matterId"] = json!("other");
        assert!(read(&params).get("quietFeedStatus").is_none());
    }

    #[test]
    fn live_request_phase_variants_decode_into_bot_session_detail_contract() {
        use peer_runtime::model::RequestPhase;
        for phase in [
            RequestPhase::WaitingHeaders,
            RequestPhase::RetryingBackoff {
                attempt: 2,
                delay_ms: 1500,
                timeout: true,
            },
            RequestPhase::Streaming {
                chars: 1024,
                elapsed_ms: 2300,
            },
            RequestPhase::ExecutingTool,
            RequestPhase::Settling,
        ] {
            let payload = json!({
                "ok": true,
                "session": {
                    "sessionId": "sess-live",
                    "workspaceId": "ws-live",
                    "conversationId": "conv-live",
                    "followUpEpoch": 0,
                    "status": "running",
                    "workerPhase": phase,
                }
            });
            let decoded: peer_contract::responses::BotSessionDetailResult =
                serde_json::from_value(payload)
                    .unwrap_or_else(|err| panic!("failed decoding {phase:?}: {err}"));
            assert!(decoded.ok);
            assert!(matches!(
                decoded.session.and_then(|s| s.worker_phase),
                Some(peer_contract::responses::WorkerPhaseOrText::Object(_))
            ));
        }
    }
}

pub fn roster_get(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let ws = params["workspaceId"].as_str().unwrap_or_default();
    Ok(
        peer_project_agent::subagent_roster::list(&ctx.config.data_home, ws)
            .unwrap_or_else(|e| json!({"ok":false,"code":e.code})),
    )
}
pub fn roster_patch(ctx: &ServerContext, mut params: Value) -> Result<Value, RpcError> {
    let ws = params["workspaceId"]
        .take()
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if let Some(m) = params.as_object_mut() {
        m.remove("workspaceId");
    }
    let Ok(patch) = serde_json::from_value(params) else {
        return Ok(json!({"ok":false,"code":"INVALID_INPUT"}));
    };
    if let Err(f) = crate::project_bot_live::ensure_lease_for_mutation(ctx, &ws) {
        return Ok(f);
    }
    let host = ctx.project_host.host();
    let result = peer_project_agent::subagent_roster::owner_patch(
        &ctx.config.data_home,
        &ws,
        &patch,
        || {
            host.holds_lease(&ws)
                .then_some(())
                .ok_or_else(|| peer_project_agent::ProjectError::code("LEASE_REQUIRED"))
        },
    );
    match result {
        Ok(receipt) => {
            host.supervisor().notify_roster(&receipt);
            Ok(receipt)
        }
        Err(e) => Ok(json!({"ok":false,"code":e.code,"message":e.detail})),
    }
}
