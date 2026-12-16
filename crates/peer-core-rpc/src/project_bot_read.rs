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

pub fn handle_bot_list(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let query = params.get("query").and_then(Value::as_str);
    let needs_you_only = params.get("needsYouOnly").and_then(Value::as_bool) == Some(true);
    let data_home = &ctx.config.data_home;
    let sessions_by_ws = SessionSupervisor::new(data_home, None).list_all_bot_sessions();
    let mut items =
        ctx.project_host
            .host()
            .directory()
            .query_items(&sessions_by_ws, query, needs_you_only);
    crate::vnext_projection::live::attach(ctx, &mut items)?;
    Ok(json!({ "ok": true, "items": items }))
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
    let sessions_by_ws = SessionSupervisor::new(data_home, None).list_all_bot_sessions();
    match ctx
        .project_host
        .host()
        .directory()
        .list_attention(workspace_id, &sessions_by_ws)
    {
        Ok(items) => Ok(json!({ "ok": true, "items": items })),
        Err(err) => Ok(json!({ "ok": false, "code": err.code })),
    }
}

pub fn handle_bot_get(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let data_home = &ctx.config.data_home;
    let sessions = SessionSupervisor::new(data_home, None).list_bot_sessions(workspace_id);
    let sessions_by_ws = std::collections::HashMap::from([(workspace_id.to_owned(), sessions)]);
    match ctx
        .project_host
        .host()
        .directory()
        .get_bot(workspace_id, &sessions_by_ws)
    {
        Ok(mut detail) => {
            crate::vnext_projection::live::attach(ctx, std::slice::from_mut(&mut detail.item))?;
            let path_exists =
                !detail.path.is_empty() && std::path::Path::new(&detail.path).is_dir();
            Ok(json!({
                "ok": true,
                "item": detail.item,
                "path": detail.path,
                "pathExists": path_exists,
                "profile": detail.profile,
            }))
        }
        Err(err) => Ok(json!({ "ok": false, "code": err.code })),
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
    Ok(list_persisted_obligation_grants_enriched(
        &ctx.config.data_home,
        workspace_id,
        parent_conversation_id,
    ))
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
        page["deliveryBlocker"] = json!(
            ctx.project_host
                .input_delivery_blocker_for(workspace_id, &thread)
        );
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
    remove_delivered_pending(&mut page);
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

    #[tokio::test]
    async fn matter_failure_receipt_preserves_navigation_and_diagnostic_in_public_conversation() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let config = crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let host = ctx.project_host.host();
        let (workspace, profile) = host.bind_workspace(repo.path(), Some("Bot")).unwrap();
        let conv = profile.agent_conversation_id.unwrap();
        let at = "2026-12-11T00:00:00.000Z";
        let card = json!({
            "cardId":"receipt", "kind":"matter_run_failure", "matterId":"matter-10", "number":10,
            "title":"Fix the filter", "transition":"failed", "failureStage":"preflight",
            "failureReasonCode":"parent_conversation_owner_mismatch",
            "failureCode":"runtime_checkout_unverified",
        });
        host.conversations().append_message_idempotent(
            &conv,
            &json!({
                "id":"receipt", "role":"assistant", "kind":"system_card", "card":"matter_run_failure",
                "content":"", "cards":[card], "createdAt":at,
            }),
            at,
            None,
        ).unwrap();
        let result = handle_bot_read_conversation(
            &ctx,
            json!({
                "workspaceId":workspace.workspace_id,"conversationId":conv,"view":"interactions",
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
        let config = crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let host = ctx.project_host.host();
        let (workspace, profile) = host.bind_workspace(repo.path(), Some("Bot")).unwrap();
        let conv = profile.agent_conversation_id.unwrap();
        let at = "2026-12-11T00:00:00.000Z";
        let append = |row| {
            host.conversations()
                .append_message_idempotent(&conv, &row, at, None)
                .unwrap()
        };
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
        let read = |limit, before: Option<&str>| {
            let mut result = handle_bot_read_conversation(&ctx, json!({
                "workspaceId":workspace.workspace_id,"conversationId":conv, "view":"interactions",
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
                "input-a",
                "new-duplicate",
                "other-error",
                "input-b",
                "new-run"
            ]
        );
        assert_eq!(rows[1]["meta"]["collapsedDuplicates"]["count"], 2);
        assert!(rows[4]["meta"]["collapsedDuplicates"].is_null());
        assert_eq!(read(1, Some("old-duplicate"))[0]["id"], "input-a");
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
                host.conversations()
                    .read_metadata(&id)
                    .unwrap()
                    .metadata
                    .is_none()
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
        let repo = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let config = crate::CoreServerConfig::new("test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let host = ctx.project_host.host();
        let (ws, profile) = host.bind_workspace(repo.path(), Some("Bot")).unwrap();
        let (denied, _) = host.bind_workspace(other.path(), Some("Other")).unwrap();
        let conv = profile.agent_conversation_id.unwrap();
        let at = "2026-12-11T00:00:00.000Z";
        for row in [
            json!({"id":"user","kind":"user_input","role":"user","createdAt":at,"content":"hello"}),
            json!({"id":"turn","turnId":"turn","role":"assistant","kind":"agent_turn","turnKind":"wake","meta":{"replyCommittedId":"silent"},"createdAt":at,"content":""}),
        ] {
            host.conversations()
                .append_message_idempotent(&conv, &row, at, None)
                .unwrap();
        }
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
            full["quietFeed"]["items"][0]["payload"]["turnId"], "turn",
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
        for id in ["historical", "handoff-active"] {
            host.conversations()
                .create_direct_conversation(
                    &peer_store::NewProjectConversation {
                        id: Some(id),
                        title: "Direct",
                        workspace_id: &ws.workspace_id,
                        workspace_path: None,
                        role: "project_agent",
                        mode: "project_agent",
                        parent_conversation_id: None,
                        created_at: at,
                    },
                    &conv,
                    &peer_protocol::runtime_harness::RuntimeBinding::default(),
                    None,
                )
                .unwrap();
        }
        let mut active = host.profiles().read(&ws.workspace_id).unwrap();
        active.active_conversation_id = Some("handoff-active".into());
        host.profiles().save(active).unwrap();
        for id in [
            "historical",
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
        for target in [json!("handoff-active"), json!(conv), Value::Null] {
            params["conversationId"] = target;
            assert_eq!(read(&params)["quietFeedStatus"], "full", "{params}");
        }
        params["conversationId"] = Value::Null;
        params["matterId"] = json!("other");
        assert!(read(&params).get("quietFeedStatus").is_none());
    }
}
