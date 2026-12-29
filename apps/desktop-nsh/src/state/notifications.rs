//! Validate frames at the transport boundary, before state or UI changes.
use super::*;
use peer_contract::{decode_notification, events::OAuthEvent, registry::*};

fn prompt(bridge: &RuntimeBridge, domain: &str, event: OAuthEvent) {
    let Some(url) = event.authorization_url.filter(|s| !s.trim().is_empty()) else {
        return;
    };
    if event.session_id.trim().is_empty() {
        return;
    }
    let prompt = peer_core_rpc::OAuthPromptEvent {
        domain: domain.into(),
        session_id: event.session_id.trim().into(),
        authorization_url: url.trim().into(),
        flow: event
            .flow
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "pkce".into()),
        user_code: event.user_code,
        expires_at: event.expires_at.map(|t| t.as_display_string()),
        provider_id: event.provider_id,
        server_id: event.server_id,
        auth_method: event.auth_method,
        state: event.state,
    };
    bridge.update_snapshot(|s| {
        // A repeated prompt must not resurrect a completed or cancelled flow.
        if domain == "llm"
            && s.oauth_session.as_ref().is_some_and(|current| {
                current.domain == domain && current.session_id == prompt.session_id
            })
        {
            return;
        }
        s.oauth_session = Some(OAuthSessionState::from_prompt_event(&prompt));
    });
}

fn matching<'a>(
    s: &'a mut RuntimeSnapshot,
    domain: &str,
    event: &OAuthEvent,
) -> Option<&'a mut OAuthSessionState> {
    s.oauth_session.as_mut().filter(|session| {
        session.domain == domain
            && session.session_id == event.session_id
            && session.pending()
            && (domain != "llm"
                || session.provider_or_server_id.is_empty()
                || event
                    .provider_id
                    .as_ref()
                    .is_none_or(|id| id == &session.provider_or_server_id))
    })
}

fn authorized(bridge: &RuntimeBridge, event: OAuthEvent) {
    bridge.update_snapshot(|s| {
        if let Some(session) = matching(s, "llm", &event) {
            session.clear_prompt();
            session.status = crate::rpc::OAuthSessionPhase::Confirming;
        }
    });
}

fn settle(bridge: &RuntimeBridge, domain: &str, event: OAuthEvent, failed: bool) {
    bridge.update_snapshot(|s| {
        let zh = s.locale.starts_with("zh");
        if let Some(session) = matching(s, domain, &event) {
            if domain == "llm" {
                let error = failed.then(|| event.code.as_deref().unwrap_or_default());
                session.settle_subscription(error, zh);
            } else {
                session.status = if failed {
                    crate::rpc::OAuthSessionPhase::Failed
                } else {
                    crate::rpc::OAuthSessionPhase::Completed
                };
            }
        }
    });
}

#[test]
fn subscription_result_only_settles_the_active_prompt_and_drops_its_url() {
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| s.locale = "zh".into());
    let start = |id: &str| {
        prompt(
            &bridge,
            "llm",
            OAuthEvent {
                session_id: id.into(),
                authorization_url: Some("https://example.invalid/auth".into()),
                provider_id: Some("entry".into()),
                user_code: Some("fixture".into()),
                ..Default::default()
            },
        )
    };
    let result = |id: &str, error: Option<&str>| OAuthEvent {
        session_id: id.into(),
        code: error.map(str::to_owned),
        provider_id: Some("entry".into()),
        ..Default::default()
    };
    let settle = |b: &RuntimeBridge, domain: &str, id: &str, error: Option<&str>| {
        settle(b, domain, result(id, error), error.is_some());
    };
    start("first");
    start("second");
    settle(&bridge, "llm", "first", Some("model_oauth_timeout"));
    settle(&bridge, "mcp", "second", None);
    assert!(bridge.snapshot().oauth_session.unwrap().pending());
    settle(
        &bridge,
        "llm",
        "second",
        Some("model_oauth_account_changed"),
    );
    settle(&bridge, "llm", "second", None);
    let session = bridge.snapshot().oauth_session.unwrap();
    assert_eq!(session.status, crate::rpc::OAuthSessionPhase::Failed);
    assert!(session.message.unwrap().contains("原账号"));
    assert!(session.authorization_url.is_empty() && session.user_code.is_none());
    start("third");
    authorized(
        &bridge,
        OAuthEvent {
            provider_id: Some("other".into()),
            ..result("third", None)
        },
    );
    assert_eq!(
        bridge.snapshot().oauth_session.unwrap().status,
        crate::rpc::OAuthSessionPhase::AwaitingAuthorization
    );
    authorized(&bridge, result("third", None));
    let pending = bridge.snapshot().oauth_session.unwrap();
    assert_eq!(pending.status, crate::rpc::OAuthSessionPhase::Confirming);
    assert!(pending.authorization_url.is_empty() && pending.user_code.is_none());
    settle(&bridge, "llm", "third", None);
    start("third");
    settle(&bridge, "llm", "third", Some("CANCELLED"));
    let session = bridge.snapshot().oauth_session.unwrap();
    assert_eq!(session.status, crate::rpc::OAuthSessionPhase::Completed);
    assert!(session.authorization_url.is_empty() && session.user_code.is_none());
}

pub(super) async fn dispatch(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    method: &str,
    params: serde_json::Value,
) -> Result<(), serde_json::Error> {
    match method {
        PROJECT_BOT_ACTIVITY | PROJECT_BOT_PROJECTION_DELTA | PROJECT_BOT_CONVERSATION_CHANGED => {
            ordered::dispatch(rpc, bridge, method, params).await
        }
        LLM_OAUTH_PROMPT => prompt(
            bridge,
            "llm",
            decode_notification::<LlmOauthPrompt>(method, params)?,
        ),
        MCP_OAUTH_PROMPT => prompt(
            bridge,
            "mcp",
            decode_notification::<McpOauthPrompt>(method, params)?,
        ),
        LLM_OAUTH_COMPLETED => settle(
            bridge,
            "llm",
            decode_notification::<LlmOauthCompleted>(method, params)?,
            false,
        ),
        MCP_OAUTH_COMPLETED => settle(
            bridge,
            "mcp",
            OAuthEvent {
                session_id: decode_notification::<McpOauthCompleted>(method, params)?.session_id,
                ..Default::default()
            },
            false,
        ),
        LLM_OAUTH_FAILED => settle(
            bridge,
            "llm",
            decode_notification::<LlmOauthFailed>(method, params)?,
            true,
        ),
        MCP_OAUTH_FAILED => settle(
            bridge,
            "mcp",
            decode_notification::<McpOauthFailed>(method, params)?,
            true,
        ),
        HOST_NOTIFICATION_SHOW => {
            let note = decode_notification::<HostNotificationShow>(method, params)?;
            if note.id.is_some_and(|id| !id.trim().is_empty()) {
                bridge.update_snapshot(|s| {
                    s.last_notification = Some(format!("{}: {}", note.title, note.body))
                });
            }
        }
        GROUP_CHAT_CHANGED => {
            let group = decode_notification::<GroupChatChanged>(method, params)?;
            hydrate_group_window(rpc, bridge, &group.group_chat_id, None).await;
            if let Ok(snap) = rpc.bootstrap().await {
                hydrate_bootstrap_and_sidecars(rpc, bridge, snap).await;
            }
        }
        PROJECT_MATTER_CHANGED => {
            let change = decode_notification::<ProjectMatterChanged>(method, params)?;
            let ws = &change.workspace_id;
            if !change.matter_id.trim().is_empty() {
                hydrate_matter_detail(
                    rpc,
                    bridge,
                    ws,
                    &change.matter_id,
                    HydrationOrigin::BackgroundSync,
                )
                .await;
            }
            let needs_projection_sync = !bridge.subscribed(ws) || {
                let snap = bridge.snapshot();
                let proj_item = snap
                    .projections
                    .get(ws)
                    .and_then(|p| p.items.iter().find(|m| m.matter_id == change.matter_id));
                match proj_item {
                    None => true,
                    Some(item) => {
                        let detail_running = snap
                            .matter_details
                            .get(&change.matter_id)
                            .is_some_and(|d| d.runs.iter().any(|r| r.is_active()));
                        let proj_running = item.presentation.as_ref().is_some_and(|p| {
                            p.phase == crate::rpc::MatterPresentationPhase::Running
                        });
                        detail_running != proj_running
                    }
                }
            };
            if needs_projection_sync {
                hydrate_single_projection(rpc, bridge, ws).await;
            }
        }
        PROJECT_BOT_CHANGED => {
            decode_notification::<ProjectBotChanged>(method, params)?;
            if let Ok(snap) = rpc.bootstrap().await {
                let prev = bridge.snapshot();
                #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                let snap = with_global_folder(&prev, snap);
                let mut stale_projection_workspaces: Vec<String> = Vec::new();
                for bot in &snap.bots {
                    let prev_workers = prev
                        .bots
                        .iter()
                        .find(|b| b.workspace_id == bot.workspace_id)
                        .map(|b| &b.active_workers);
                    let workers_changed = prev_workers != Some(&bot.active_workers);
                    let worker_missing_in_proj = bot.active_workers.iter().any(|w| {
                        let Some(mid) = w.matter_id.as_deref().filter(|s| !s.is_empty()) else {
                            return false;
                        };
                        prev.projections.get(&bot.workspace_id).is_none_or(|p| {
                            !p.items.iter().any(|m| {
                                m.matter_id == mid
                                    && m.presentation.as_ref().is_some_and(|pr| {
                                        pr.phase == crate::rpc::MatterPresentationPhase::Running
                                    })
                            })
                        })
                    });
                    if workers_changed || worker_missing_in_proj {
                        stale_projection_workspaces.push(bot.workspace_id.clone());
                    }
                }
                let stable = snap
                    .bots
                    .iter()
                    .take(6)
                    .all(|b| bridge.subscribed(&b.workspace_id));
                if stable {
                    apply_bootstrap(bridge, snap);
                    for ws in stale_projection_workspaces {
                        hydrate_single_projection(rpc, bridge, &ws).await;
                    }
                } else {
                    Box::pin(hydrate_bootstrap_and_sidecars(rpc, bridge, snap)).await
                }
            }
        }
        PAGE_UPDATED => {
            decode_notification::<PageUpdated>(method, params)?;
            if let Ok(pages) = rpc.page_list(None).await {
                bridge.update_snapshot(|s| {
                    for wb in s.workbench_workspaces.values_mut() {
                        wb.pages = pages.clone();
                    }
                });
            }
        }
        FS_DIR_CHANGED => {
            if let Some(ws) = decode_notification::<FsDirChanged>(method, params)?.workspace_id {
                hydrate_single_projection(rpc, bridge, &ws).await;
            }
        }
        RESOURCE_EDIT_CHANGED => {
            let change = decode_notification::<ResourceEditChanged>(method, params)?;
            hydrate_single_projection(rpc, bridge, &change.workspace_id).await;
        }
        LLM_PROVIDERS_CHANGED => {
            decode_notification::<LlmProvidersChanged>(method, params)?;
            Box::pin(crate::state_wave4::refresh_providers_and_catalog(
                rpc, bridge,
            ))
            .await;
        }
        ROUTINE_CHANGED | VAULT_CHANGED => {
            match method {
                ROUTINE_CHANGED => {
                    decode_notification::<RoutineChanged>(method, params)?;
                }
                _ => {
                    decode_notification::<VaultChangedSpec>(method, params)?;
                }
            }
            Box::pin(crate::state_wave4::hydrate_wave4_domains_rpc(rpc, bridge)).await;
        }
        SETTINGS_CHANGED | WORKSPACES_CHANGED | PROJECT_BOT_GLOBAL_PREFERENCES_CHANGED => {
            match method {
                SETTINGS_CHANGED => {
                    decode_notification::<SettingsChangedSpec>(method, params)?;
                    crate::state_wave4::edits::refresh(rpc, bridge).await;
                }
                WORKSPACES_CHANGED => {
                    decode_notification::<WorkspacesChangedSpec>(method, params)?;
                }
                _ => {
                    decode_notification::<ProjectBotGlobalPreferencesChanged>(method, params)?;
                }
            }
            if !bridge.current_reader(rpc) {
                return Ok(());
            }
            if let Ok(snap) = rpc.bootstrap().await {
                if !bridge.current_reader(rpc) {
                    return Ok(());
                }
                Box::pin(hydrate_bootstrap_and_sidecars(rpc, bridge, snap)).await;
            }
        }
        // These domains have no desktop view subscription. Validate without repainting.
        BUS_EVENT => {
            decode_notification::<BusEvent>(method, params)?;
        }
        CHAT_STREAM_ABORTED => {
            decode_notification::<ChatStreamAborted>(method, params)?;
        }
        CHAT_STREAM_ACTIVE_CHANGED => {
            decode_notification::<ChatStreamActiveChanged>(method, params)?;
        }
        CHAT_STREAM_COMPACTION => {
            decode_notification::<ChatStreamCompaction>(method, params)?;
        }
        CHAT_STREAM_DELTA => {
            decode_notification::<ChatStreamDelta>(method, params)?;
        }
        CHAT_STREAM_DONE => {
            decode_notification::<ChatStreamDone>(method, params)?;
            sync_stale_active_bot_projections(rpc, bridge).await;
        }
        CHAT_STREAM_ERROR => {
            decode_notification::<ChatStreamError>(method, params)?;
        }
        CHAT_STREAM_PERMISSION_REQUEST => {
            decode_notification::<ChatStreamPermissionRequest>(method, params)?;
        }
        CHAT_STREAM_PERMISSION_SETTLED => {
            decode_notification::<ChatStreamPermissionSettled>(method, params)?;
        }
        CHAT_STREAM_THINKING => {
            decode_notification::<ChatStreamThinking>(method, params)?;
        }
        CHAT_STREAM_TOOL_CALL => {
            decode_notification::<ChatStreamToolCall>(method, params)?;
        }
        CHAT_STREAM_TOOL_RESULT => {
            decode_notification::<ChatStreamToolResult>(method, params)?;
        }
        CHAT_STREAM_USAGE => {
            decode_notification::<ChatStreamUsage>(method, params)?;
        }
        CLASSIC_CONVERSATIONS_CHANGED => {
            decode_notification::<ClassicConversationsChanged>(method, params)?;
        }
        GOAL_RUNNER_CHANGED => {
            decode_notification::<GoalRunnerChanged>(method, params)?;
            sync_stale_active_bot_projections(rpc, bridge).await;
        }
        LEASE_CHANGED => {
            decode_notification::<LeaseChanged>(method, params)?;
        }
        LLM_OAUTH_AUTHORIZED => {
            authorized(
                bridge,
                decode_notification::<LlmOauthAuthorized>(method, params)?,
            );
        }
        LLM_OAUTH_REFRESHED => {
            decode_notification::<LlmOauthRefreshed>(method, params)?;
        }
        PRESENCE_CHANGED => {
            decode_notification::<PresenceChanged>(method, params)?;
        }
        PROJECT_BOT_OBLIGATION_GRANTS => {
            decode_notification::<ProjectBotObligationGrants>(method, params)?;
        }
        RUNTIME_INSTALL_PROGRESS => {
            decode_notification::<RuntimeInstallProgress>(method, params)?;
        }
        RUNTIME_INSTANCES_PROBED => {
            decode_notification::<RuntimeInstancesProbed>(method, params)?;
        }
        RUNTIME_EVENT => {
            decode_notification::<RuntimeEvent>(method, params)?;
        }
        TASK_OVERVIEW_CHANGED => {
            decode_notification::<TaskOverviewChanged>(method, params)?;
            sync_stale_active_bot_projections(rpc, bridge).await;
        }
        WORKSPACE_BOT_TEAMS_CHANGED => {
            decode_notification::<WorkspaceBotTeamsChanged>(method, params)?;
        }
        WORKER_QUEUE_DELTA => {
            let covered = params["items"].is_array()
                && params.get("nextCursor").is_none()
                && params.get("hasMore").is_none();
            let mut delta = decode_notification::<WorkerQueueDelta>(method, params)?;
            if !covered {
                delta.state_revision = None;
            }
            let key = super::worker_queue::QueueTargetKey {
                workspace_id: delta.workspace_id.clone(),
                target_kind: delta.target_kind,
                target_id: delta.target_id.clone(),
            };
            if bridge.current_reader(rpc) && bridge.worker_queues.notification(delta) {
                bridge.hydrate_worker_queue(key);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Ensures newly spawned or running sub-workers reflected in the roster are
/// never missing or stale in the right-hand "工作现场" projection (r45f Fix 10).
async fn sync_stale_active_bot_projections(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    let stale: Vec<String> = {
        let snap = bridge.snapshot();
        snap.bots
            .iter()
            .filter(|bot| {
                !bot.active_workers.is_empty()
                    && bot.active_workers.iter().any(|w| {
                        let Some(mid) = w.matter_id.as_deref().filter(|s| !s.is_empty()) else {
                            return false;
                        };
                        snap.projections.get(&bot.workspace_id).is_none_or(|p| {
                            !p.items.iter().any(|m| {
                                m.matter_id == mid
                                    && m.presentation.as_ref().is_some_and(|pr| {
                                        pr.phase == crate::rpc::MatterPresentationPhase::Running
                                    })
                            })
                        })
                    })
            })
            .map(|b| b.workspace_id.clone())
            .collect()
    };
    for ws in stale {
        hydrate_single_projection(rpc, bridge, &ws).await;
    }
}

// A global bot has a private Core folder from project.bot.get, not a row
// in the user's project list. A list-only refresh must not replace the
// editor between its click and its receipt. As with roster_with_paths,
// carry display metadata only within the same live registration.
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
fn with_global_folder(
    previous: &RuntimeSnapshot,
    mut next: BootstrapSnapshot,
) -> BootstrapSnapshot {
    if previous.connected
        && !previous.reconnecting
        && previous.generation == next.connection_generation
        && previous.daemon_pid == next.daemon_pid
    {
        for bot in next
            .bots
            .iter_mut()
            .filter(|b| b.is_global() && b.path.is_empty())
        {
            if let Some(reg) = bot
                .profile
                .registration_id
                .as_deref()
                .filter(|r| !r.is_empty())
                && let Some(old) = previous.bots.iter().find(|b| {
                    b.is_global()
                        && b.workspace_id == bot.workspace_id
                        && b.bot_id == bot.bot_id
                        && b.profile.registration_id.as_deref() == Some(reg)
                        && b.logical_conversation_id == bot.logical_conversation_id
                })
            {
                bot.path.clone_from(&old.path);
            }
        }
    }
    next
}

#[test]
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
fn global_folder_follows_only_the_live_registration() {
    let mut bot = BotListItem {
        workspace_id: "__global__".into(),
        bot_id: "global-r46".into(),
        logical_conversation_id: "first".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("r".into());
    let next = BootstrapSnapshot {
        bots: vec![bot.clone()],
        daemon_pid: 24,
        connection_generation: 7,
        ..Default::default()
    };
    bot.path = "/isolated/global".into();
    let mut before = RuntimeSnapshot::default();
    before.bots.push(bot);
    before.daemon_pid = 24;
    before.connected = true;
    before.generation = 7;
    assert_eq!(
        with_global_folder(&before, next.clone()).bots[0].path,
        "/isolated/global"
    );
    let mut updated = next.clone();
    updated.bots[0].path = "/isolated/next".into();
    assert_eq!(with_global_folder(&before, updated.clone()), updated);
    for change in 0..4 {
        let mut other = next.clone();
        match change {
            0 => other.connection_generation += 1,
            1 => other.daemon_pid += 1,
            2 => other.bots[0].profile.registration_id = Some("new".into()),
            _ => other.bots[0].logical_conversation_id = "other".into(),
        }
        assert_eq!(with_global_folder(&before, other.clone()), other);
    }
    before.reconnecting = true;
    assert_eq!(with_global_folder(&before, next.clone()), next);
}
