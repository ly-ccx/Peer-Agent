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
    bridge
        .update_snapshot(|s| s.oauth_session = Some(OAuthSessionState::from_prompt_event(&prompt)));
}
fn settle(bridge: &RuntimeBridge, session_id: String, completed: bool) {
    bridge.update_snapshot(|s| {
        if let Some(session) = s
            .oauth_session
            .as_mut()
            .filter(|session| session.session_id == session_id)
        {
            session.status = if completed {
                crate::rpc::OAuthSessionPhase::Completed
            } else {
                crate::rpc::OAuthSessionPhase::Failed
            };
        }
    });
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
            decode_notification::<LlmOauthCompleted>(method, params)?.session_id,
            true,
        ),
        MCP_OAUTH_COMPLETED => settle(
            bridge,
            decode_notification::<McpOauthCompleted>(method, params)?.session_id,
            true,
        ),
        LLM_OAUTH_FAILED => settle(
            bridge,
            decode_notification::<LlmOauthFailed>(method, params)?.session_id,
            false,
        ),
        MCP_OAUTH_FAILED => settle(
            bridge,
            decode_notification::<McpOauthFailed>(method, params)?.session_id,
            false,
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
            if let Ok(snap) = rpc.bootstrap().await {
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
            decode_notification::<LlmOauthAuthorized>(method, params)?;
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
            let delta = decode_notification::<WorkerQueueDelta>(method, params)?;
            let key = super::worker_queue::QueueTargetKey {
                workspace_id: delta.workspace_id.clone(),
                target_kind: delta.target_kind,
                target_id: delta.target_id.clone(),
            };
            let previous = bridge.worker_queues.get(&key).state_revision;
            if previous > 0
                && delta
                    .state_revision
                    .is_some_and(|rev| rev > previous.saturating_add(1))
            {
                bridge.hydrate_worker_queue(key);
            } else {
                bridge.worker_queues.apply_delta(delta);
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
