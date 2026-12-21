//! Wave 4 modular state reducers, Core RPC dispatchers, and rich verification fixtures
//! for the 11-section Settings Center, Bot Drawer + Cat Workshop, Usage Modal,
//! `Cmd+K` Global Search, Onboarding, Automations Center, and Skills/MCP Workbench.

#![forbid(unsafe_code)]

use crate::{
    rpc::{
        AppearanceDiffStyle, AutomationCenterState, AutomationProposalItem, AutomationRoutineItem,
        AutomationRunRecord, BotAvatarModel, BotMemoryCandidate, BotMemoryEntry, BotMemoryState,
        CapabilityWorkbenchState, CurrencyRateCatalog, DailyActivityPoint, FullSettingsState,
        InstalledSkillItem, LlmChannelModelEntry, LlmProviderRecord, MarketplaceSkillItem,
        McpProjectedTool, McpServerRecord, ModelRoutingRoleEntry, ModelRoutingState,
        OAuthSessionPhase, PeerRpcClient, QuotaChannelCard, QuotaHealth, QuotaWindowItem,
        RemoteAccessState, RemotePairedDevice, RemotePairingSession, RuntimeBinding,
        RuntimeDirectoryEntry, RuntimeDirectoryState, SecurityCenterState, SettingsAppearanceMode,
        UnifiedUsageState, UpdateCenterState, UpdateChannelPreference, UsageAttributionRow,
        UsageHeatmapCell, VaultApprovalRuleItem, VaultTemplateRecord,
        apply_channel_budget_response, apply_settings_json, build_redacted_diagnostics_json,
        decode_installed_skills, decode_mcp_servers, decode_model_routing, decode_providers_list,
        decode_remote_access_state, decode_routines_list, decode_runtime_catalog_with_llm,
        decode_runtime_directory, decode_sandbox_status, decode_security_center_extras,
        default_shortcut_bindings, merge_usage_snapshot, sort_quota_channels,
    },
    state::{AppCommand, RuntimeBridge, RuntimeSnapshot, apply_wave3_verification_fixture},
};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

fn next_operation_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("nsh-{prefix}-{nanos}")
}

/// Generates a deterministic 6-digit security fingerprint from host ID and pairing token.
pub fn derive_pairing_fingerprint(seed: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for byte in seed.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    format!("{:06}", hash % 1_000_000)
}

pub async fn refresh_providers_and_catalog(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    let (groups_res, list_fallback, catalog_res) = tokio::join!(
        rpc.llm_providers_groups(),
        rpc.llm_providers_list(),
        rpc.load_runtime_catalog(),
    );
    let raw_providers = groups_res.ok().or_else(|| list_fallback.ok());
    let mut parsed_providers = raw_providers
        .as_ref()
        .map(decode_providers_list)
        .unwrap_or_default();

    for prov in &mut parsed_providers {
        if !prov.group_id.trim().is_empty()
            && let Ok(budget_val) = rpc.usage_channel_budget(&prov.group_id).await
        {
            apply_channel_budget_response(prov, &budget_val);
        }
    }

    bridge.update_snapshot(|s| {
        if raw_providers.is_some() {
            s.providers = parsed_providers;
        }
        if let Ok(cat) = catalog_res {
            s.runtime_catalog = cat;
        }
    });
}

fn apply_directory(s: &mut RuntimeSnapshot, dir: RuntimeDirectoryState, partial: bool) {
    s.runtime_directory = dir;
    s.runtime_directory.load_failed = partial;
    if let Some(peer) = s
        .runtime_directory
        .entries
        .iter_mut()
        .find(|e| e.is_builtin)
        && let Some(engine) = s.runtime_catalog.engines.iter().find(|e| e.kind == "peer")
    {
        peer.models = engine.models.iter().map(|m| m.label.clone()).collect();
        peer.efforts = engine.supported_efforts.clone();
    }
}

/// Hydrates all Settings, Providers, Runtimes, Model Routing, Usage/Quotas, Security/Vault/Sandbox,
/// Remote Access, Routines, and Skills/MCP domains directly from real `peer-native` RPCs.
///
/// Uses a 2-phase pipeline so fast local-disk domains (grouped Model Providers, Peer Core model
/// catalog, channel budgets, Settings, Usage, Security, Remote Access, Routines, Skills/MCP)
/// publish to the UI in <50ms WITHOUT blocking behind slower external CLI probes
/// (`runtime.instances.probe({ all: true })`).
pub async fn hydrate_wave4_domains_rpc(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    // Phase 1: fast local-JSON / SQLite RPCs (zero external CLI subprocess spawning).
    let (
        providers_groups_res,
        providers_list_res,
        llm_catalog_res,
        settings_raw_res,
        global_rules_res,
        rt_instances_res,
        rt_manifests_res,
        rt_pool_res,
        routing_res,
        usage_snap,
        usage_stats,
        usage_daily,
        sandbox_res,
        sandbox_hooks_res,
        vault_rules_res,
        computer_use_res,
        remote_st,
        remote_dev,
        routines_res,
        routines_state_res,
        skills_res,
        mcp_inst,
        mcp_caps,
    ) = tokio::join!(
        rpc.llm_providers_groups(),
        rpc.llm_providers_list(),
        rpc.llm_catalog(),
        rpc.get_settings_raw(),
        rpc.vault_global_rules_get(),
        rpc.runtime_instances_list(),
        rpc.runtime_manifests_list(),
        rpc.runtime_pool_status(),
        rpc.model_routing_get(),
        rpc.usage_snapshot(),
        rpc.usage_stats(),
        rpc.usage_daily("1m"),
        rpc.sandbox_status(),
        rpc.sandbox_hooks_list(),
        rpc.vault_rules_list(),
        rpc.computer_use_policy_get(),
        rpc.remote_access_status(),
        rpc.remote_access_list_devices(),
        rpc.routines_list(),
        rpc.routines_runtime_state(),
        rpc.skills_list(),
        rpc.mcp_list_installed(),
        rpc.mcp_list_capabilities(),
    );

    let incomplete = (providers_groups_res.is_err() && providers_list_res.is_err())
        || llm_catalog_res.is_err()
        || settings_raw_res.is_err()
        || global_rules_res.is_err()
        || routing_res.is_err()
        || usage_snap.is_err()
        || usage_daily.is_err()
        || usage_stats.is_err()
        || sandbox_res.is_err()
        || sandbox_hooks_res.is_err()
        || vault_rules_res.is_err()
        || computer_use_res.is_err();
    let raw_providers = providers_groups_res
        .ok()
        .or_else(|| providers_list_res.ok());
    let llm_catalog_val = llm_catalog_res.ok();
    let rt_instances_val = rt_instances_res.ok();
    let rt_manifests_val = rt_manifests_res.ok();
    let rt_pool_val = rt_pool_res.ok();

    let mut parsed_providers = raw_providers
        .as_ref()
        .map(decode_providers_list)
        .unwrap_or_default();

    // Hydrate real ADR 142 channel budgets for every grouped channel.
    for prov in &mut parsed_providers {
        if !prov.group_id.trim().is_empty()
            && let Ok(budget_val) = rpc.usage_channel_budget(&prov.group_id).await
        {
            apply_channel_budget_response(prov, &budget_val);
        }
    }

    // Build immediate dynamic runtime catalog (Peer Core models + registered instances)
    // before external CLI probes complete so Composer & Settings never stall on cold start.
    let initial_catalog = decode_runtime_catalog_with_llm(
        None,
        rt_instances_val.as_ref(),
        rt_manifests_val.as_ref(),
        &[],
        llm_catalog_val.as_ref(),
        raw_providers.as_ref(),
    );

    let proposals = rpc.proposal_metadata().await;
    bridge.update_snapshot(|s| {
        if incomplete && s.command_error.is_none() {
            s.command_error = Some("部分设置未能加载，请重新打开设置重试".into());
        }
        if let Ok(rows) = proposals {
            s.automations.proposals = crate::rpc::automations::active_proposals(&rows);
        }
        let preferences = settings_raw_res.as_ref().ok();
        if settings_raw_res.is_ok() || global_rules_res.is_ok() {
            apply_settings_json(
                &mut s.settings_state,
                preferences,
                global_rules_res.ok().as_ref(),
            );
        }
        if raw_providers.is_some() {
            s.providers = parsed_providers;
        }
        if !initial_catalog.engines.is_empty() {
            s.runtime_catalog = initial_catalog;
        }
        s.runtime_directory.load_failed = true;
        if rt_instances_val.is_some() {
            let dir = decode_runtime_directory(
                rt_instances_val.as_ref(),
                rt_manifests_val.as_ref(),
                None,
                rt_pool_val.as_ref(),
            );
            if dir.entries.iter().any(|e| e.is_builtin) {
                apply_directory(s, dir, rt_pool_val.is_none() || rt_manifests_val.is_none());
            }
        }
        if let Ok(val) = routing_res {
            s.model_routing = decode_model_routing(&val, &s.model_routing);
        }
        merge_usage_snapshot(
            &mut s.usage_state,
            usage_snap.ok().as_ref(),
            usage_stats.ok().as_ref(),
            usage_daily.ok().as_ref(),
        );
        if let Ok(val) = sandbox_res {
            decode_sandbox_status(&val, &mut s.security_state);
        }
        decode_security_center_extras(
            &mut s.security_state,
            vault_rules_res.ok().as_ref(),
            sandbox_hooks_res.ok().as_ref(),
            computer_use_res.ok().as_ref(),
        );
        if let Some(raw) = preferences {
            if let Some(key) = raw["emergencyStopHotkey"].as_str() {
                s.security_state.emergency_stop_hotkey = key.into();
            }
            if let Some(currency) = raw["usageCurrency"].as_str() {
                s.usage_state.currency_catalog.display_currency = currency.into();
            }
        }
        match (&remote_st, &remote_dev) {
            (Ok(status), Ok(devices)) => {
                let previous = s.remote_access.active_pairing.take();
                s.remote_access = decode_remote_access_state(Some(status), Some(devices));
                if s.remote_access.enabled
                    && let Some(mut session) = previous
                {
                    session.fingerprint_6digit = status["pendingConfirmations"]
                        .as_array()
                        .and_then(|rows| rows.iter().find(|r| r["pairingId"] == session.pairing_id))
                        .and_then(|r| r["fingerprint"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    s.remote_access.active_pairing = Some(session);
                }
            }
            _ => {
                s.remote_access.unavailable = true;
                tracing::warn!(
                    method = "remoteAccess.status/listDevices",
                    "remote service unavailable"
                );
            }
        }
        if let Ok(val) = routines_res {
            if let Some(gp) = val.get("globallyPaused").and_then(Value::as_bool) {
                s.automations.scheduler_paused = gp;
            }
            s.automations.routines = decode_routines_list(&val);
        }
        if let Ok(st) = routines_state_res
            && let Some(paused) = st
                .get("paused")
                .or_else(|| st.get("globallyPaused"))
                .and_then(Value::as_bool)
        {
            s.automations.scheduler_paused = paused;
        }
        if let Ok(val) = skills_res {
            s.capabilities.installed_skills = decode_installed_skills(&val);
        }
        if let Ok(inst_val) = mcp_inst {
            s.capabilities.mcp_servers = decode_mcp_servers(&inst_val, mcp_caps.ok().as_ref());
        }
    });

    // Phase 2: probe external CLIs ONCE and enrich both `runtime_directory` and `runtime_catalog`.
    if let Ok(probes_val) = rpc.runtime_instances_probe_all().await
        && probes_val["revision"].as_u64()
            == rt_instances_val
                .as_ref()
                .and_then(|v| v["revision"].as_u64())
    {
        let enriched_catalog = decode_runtime_catalog_with_llm(
            None,
            rt_instances_val.as_ref(),
            rt_manifests_val.as_ref(),
            std::slice::from_ref(&probes_val),
            llm_catalog_val.as_ref(),
            raw_providers.as_ref(),
        );
        let enriched_dir = rt_instances_val.as_ref().map(|_| {
            decode_runtime_directory(
                rt_instances_val.as_ref(),
                rt_manifests_val.as_ref(),
                Some(&probes_val),
                rt_pool_val.as_ref(),
            )
        });
        bridge.update_snapshot(|s| {
            if !enriched_catalog.engines.is_empty() {
                s.runtime_catalog = enriched_catalog;
            }
            if let Some(dir) = enriched_dir
                && dir.entries.iter().any(|e| e.is_builtin)
            {
                apply_directory(s, dir, rt_pool_val.is_none() || rt_manifests_val.is_none());
            }
        });
    } else {
        tracing::warn!(
            method = "runtime.instances.probe",
            "runtime health check unavailable"
        );
        bridge.update_snapshot(|s| s.runtime_directory.load_failed = true);
    }
    if let Ok(mut loaded) = bridge.settings_loaded.lock() {
        *loaded = (!incomplete).then(std::time::Instant::now);
    }
}

/// Core shallow-merges the top level. Preserve unknown nested fields and submit only changed keys.
async fn save_preferences(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    next: &FullSettingsState,
) -> Result<(), ()> {
    let snapshot = bridge.snapshot();
    let prior = &snapshot.settings_state;
    let mut patch = json!({});
    if prior.reply_language != next.reply_language {
        patch["replyLanguage"] = json!(next.reply_language);
    }
    if prior.system_instructions != next.system_instructions {
        patch["systemInstructions"] = json!(next.system_instructions);
    }
    if prior.git_branch_prefix != next.git_branch_prefix
        || prior.default_worktree_base != next.default_worktree_base
        || prior.shortcuts != next.shortcuts
    {
        let current = rpc.get_settings_raw().await.map_err(|_| ())?;
        if prior.git_branch_prefix != next.git_branch_prefix
            || prior.default_worktree_base != next.default_worktree_base
        {
            patch["git"] = current["git"].clone();
            if !patch["git"].is_null() && !patch["git"].is_object() {
                return Err(());
            }
            patch["git"]["branchPrefix"] = json!(next.git_branch_prefix);
            patch["git"]["defaultWorktreeBase"] = json!(next.default_worktree_base);
        }
        if prior.shortcuts != next.shortcuts {
            let mut keys = current["shortcuts"].clone();
            if !keys.is_null() && !keys.is_object() {
                return Err(());
            }
            for key in &next.shortcuts {
                if prior.shortcuts.iter().any(|b| b == key) {
                    continue;
                }
                if key.id == "computer_use_emergency_stop" {
                    crate::platform::hotkeys::normalize_nsh_accelerator(
                        &key.accelerator,
                        cfg!(target_os = "macos"),
                    )
                    .map_err(|_| ())?;
                    patch["emergencyStopHotkey"] = json!(key.accelerator);
                } else {
                    keys[&key.id] = json!(key.accelerator);
                }
            }
            if keys != current["shortcuts"] {
                patch["shortcuts"] = keys;
            }
        }
    }
    if patch != json!({}) {
        let raw = rpc.update_settings_patch(patch).await.map_err(|_| ())?;
        bridge.update_snapshot(|s| {
            apply_settings_json(&mut s.settings_state, Some(&raw), None);
            if let Some(key) = raw["emergencyStopHotkey"].as_str() {
                s.security_state.emergency_stop_hotkey = key.into();
            }
        });
    }
    if prior.memory_auto_organize != next.memory_auto_organize
        || prior.memory_preference_learning != next.memory_preference_learning
    {
        let ws = &snapshot
            .bots
            .iter()
            .find(|b| b.is_global())
            .or_else(|| snapshot.bots.first())
            .ok_or(())?
            .workspace_id;
        let record = rpc.project_memory_list(ws).await.map_err(|_| ())?;
        let revision = record["policy"]["settingsRevision"].as_str().ok_or(())?;
        let mut changes = json!({});
        if prior.memory_auto_organize != next.memory_auto_organize {
            changes["autoCurate"] = json!(next.memory_auto_organize);
        }
        if prior.memory_preference_learning != next.memory_preference_learning {
            changes["learnPreferences"] = json!(next.memory_preference_learning);
        }
        let receipt = rpc
            .inner()
            .request(
                "project.memory.setSwitches",
                json!({"workspaceId":ws,"patch":changes,"expected":{"settingsRevision":revision}}),
            )
            .await
            .map_err(|_| ())?;
        if receipt["ok"] != true {
            return Err(());
        }
        let raw = rpc.get_settings_raw().await.map_err(|_| ())?;
        bridge.update_snapshot(|s| apply_settings_json(&mut s.settings_state, Some(&raw), None));
    }
    Ok(())
}

async fn refresh_memory(rpc: &PeerRpcClient, bridge: &RuntimeBridge, workspace_id: String) {
    match rpc.bot_memory(&workspace_id).await {
        Ok(state) => bridge.update_snapshot(|s| {
            s.bot_memories.insert(workspace_id, state);
        }),
        Err(_) => {
            tracing::warn!(
                method = "project.memory.list/memory.candidates.list",
                path = "policy/items/candidates",
                "memory unavailable"
            );
            bridge.update_snapshot(|s| {
                s.command_error = Some("记忆加载失败，请重新打开设置重试".into())
            });
        }
    }
}

async fn refresh_servers(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    let (installed, caps) = tokio::join!(rpc.mcp_list_installed(), rpc.mcp_list_capabilities());
    bridge.update_snapshot(|s| match installed {
        Ok(v) => s.capabilities.mcp_servers = decode_mcp_servers(&v, caps.ok().as_ref()),
        Err(_) => s.command_error = Some("无法刷新服务 / Could not refresh servers".into()),
    });
}
async fn refresh_automations(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    let (items, rows) = tokio::join!(rpc.routines_list(), rpc.proposal_metadata());
    bridge.update_snapshot(|s| match (items, rows) {
        (Ok(v), Ok(rows)) => {
            s.automations.routines = decode_routines_list(&v);
            s.automations.proposals = crate::rpc::automations::active_proposals(&rows);
            if let Some(b) = v["globallyPaused"].as_bool() {
                s.automations.scheduler_paused = b;
            }
        }
        _ => s.command_error = Some("无法刷新任务 / Could not refresh tasks".into()),
    });
}
/// Dispatches Wave 4 commands to the real in-process `PeerRpcClient` (called from the
/// background Tokio worker loop in `state.rs`).
pub async fn handle_wave4_worker_command(
    rpc: &PeerRpcClient,
    bridge: &Arc<RuntimeBridge>,
    cmd: AppCommand,
) {
    if matches!(cmd, AppCommand::RefreshSettingsIfStale) {
        // The Core worker serializes commands. Recheck freshness here after queued reads finish.
        let fresh = bridge
            .settings_loaded
            .lock()
            .is_ok_and(|last| last.is_some_and(|t| t.elapsed().as_secs() < 30));
        if !fresh {
            hydrate_wave4_domains_rpc(rpc, bridge).await;
        }
        return;
    }
    bridge.update_snapshot(|s| s.command_error = None);
    let fail = |msg: &str| bridge.update_snapshot(|s| s.command_error = Some(msg.into()));
    let confirmed = |v: &Value| v["ok"] != false && v["success"] != false;

    let refresh = matches!(
        &cmd,
        AppCommand::SetDefaultRuntimeInstance(_)
            | AppCommand::InstallManagedRuntime { .. }
            | AppCommand::SaveRuntime { .. }
            | AppCommand::DeleteRuntime { .. }
            | AppCommand::ReleaseIdleRuntimePool
            | AppCommand::UpdateModelRouting { .. }
            | AppCommand::RevokeVaultRule(_)
            | AppCommand::SetRemoteAccessConfig { .. }
            | AppCommand::RevokeRemoteDevice(_)
            | AppCommand::CreateAutomation(_)
            | AppCommand::RunAutomationNow(_)
            | AppCommand::ToggleSkillEnabled { .. }
            | AppCommand::InstallMarketSkill { .. }
    );
    match cmd {
        AppCommand::RefreshOsPermissions => {
            let state = bridge.snapshot();
            let probe = crate::platform::permissions::probe_current_os_permissions(
                state.os_permissions.notifications_state,
                state.locale.starts_with("zh"),
            );
            bridge.update_snapshot(|s| s.os_permissions = probe);
        }
        AppCommand::ExportRedactedDiagnostics => {
            let s = bridge.snapshot();
            let bundle = build_redacted_diagnostics_json(
                &s.server_version,
                s.daemon_pid,
                s.update_center.channel,
                s.runtime_directory.entries.len(),
                s.providers.len(),
                s.bots.len(),
                &s.security_state.sandbox_backend,
                s.remote_access.enabled,
            );
            match crate::platform::export_diagnostics(&bundle) {
                Ok(path) => bridge.update_snapshot(|s| {
                    s.update_center.last_exported_diagnostics = Some(bundle);
                    s.update_center.export_path = Some(path.display().to_string());
                }),
                Err(_) => fail("诊断文件未保存 / Could not save diagnostics"),
            }
        }
        AppCommand::SetEmergencyStopHotkey(ref key) => {
            if crate::platform::hotkeys::normalize_nsh_accelerator(key, cfg!(target_os = "macos"))
                .is_err()
            {
                fail("快捷键无效 / Invalid shortcut");
            } else if rpc
                .update_settings_patch(json!({"emergencyStopHotkey":key}))
                .await
                .is_ok_and(|raw| raw["emergencyStopHotkey"] == key.as_str())
            {
                bridge.update_snapshot(|s| s.security_state.emergency_stop_hotkey = key.clone());
            } else {
                fail("快捷键未保存 / Shortcut was not saved")
            }
        }
        AppCommand::SetUsageCurrency(currency) => {
            if rpc
                .update_settings_patch(json!({"usageCurrency":currency}))
                .await
                .is_ok_and(|raw| raw["usageCurrency"] == currency)
            {
                bridge.update_snapshot(|s| {
                    s.usage_state.currency_catalog.display_currency = currency
                });
            } else {
                fail("币种未保存 / Currency was not saved")
            }
        }
        AppCommand::RegisterMcpServer(record) => {
            if record.transport != "streamable_http"
                || !rpc
                    .register_server(&record)
                    .await
                    .as_ref()
                    .is_ok_and(confirmed)
            {
                fail("服务注册失败，请检查地址和授权 / Check the server address and authorization")
            }
            refresh_servers(rpc, bridge).await;
        }
        AppCommand::DecideAutomationProposal {
            proposal_id,
            approve,
        } => {
            let Some(proposal) = bridge
                .snapshot()
                .automations
                .proposals
                .into_iter()
                .find(|p| {
                    p.proposal_id == proposal_id
                        && !p.fingerprint.is_empty()
                        && !p.conversation_id.is_empty()
                })
            else {
                fail("提议已失效，请刷新 / Refresh this proposal");
                return;
            };
            if !rpc
                .act_on_proposal(&proposal, approve)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新提议 / Decision unconfirmed. Refresh proposals.")
            }
            refresh_automations(rpc, bridge).await;
        }
        AppCommand::SubmitOAuthCode { session_id, code } => {
            let Some(session) = bridge.snapshot().oauth_session.filter(|s| {
                s.session_id == session_id && s.status == OAuthSessionPhase::AwaitingAuthorization
            }) else {
                fail("登录已过期 / Sign-in expired");
                return;
            };
            if session.domain != "mcp" {
                fail(
                    "请在浏览器完成登录，不支持手动提交 / Complete sign-in in your browser. Manual codes are unsupported.",
                );
                return;
            }
            let ok = rpc
                .finish_mcp_login(&session.provider_or_server_id, &code)
                .await
                .as_ref()
                .is_ok_and(confirmed);
            bridge.update_snapshot(|s| {
                if let Some(current) = s
                    .oauth_session
                    .as_mut()
                    .filter(|c| c.session_id == session_id)
                {
                    current.status = if ok {
                        OAuthSessionPhase::Completed
                    } else {
                        OAuthSessionPhase::Failed
                    };
                    current.message = (!ok).then(|| "登录未完成 / Sign-in failed".into());
                }
            });
            refresh_servers(rpc, bridge).await;
        }
        AppCommand::HydrateWave4Domains => {
            hydrate_wave4_domains_rpc(rpc, bridge).await;
        }
        AppCommand::SaveFullSettings(next) => {
            if !rpc
                .set_locale(&next.locale)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
            let saved = async {
                let mut appearance = rpc
                    .appearance_patch(next.appearance_mode, Some(next.glass_opacity))
                    .await?;
                appearance["bodyFontSize"] = json!(next.body_font_size.clamp(12, 20));
                appearance["codeFontSize"] = json!(next.code_font_size.clamp(11, 18));
                rpc.update_settings_patch(json!({
                    "locale": next.locale,
                    "appearance": appearance,

                }))
                .await
            }
            .await;
            match saved {
                Ok(raw) => bridge.update_snapshot(|s| {
                    apply_settings_json(&mut s.settings_state, Some(&raw), None)
                }),
                Err(_) => {
                    let current = rpc.get_settings_raw().await.ok();
                    bridge.update_snapshot(|s| {
                        apply_settings_json(&mut s.settings_state, current.as_ref(), None);
                        s.command_error = Some(
                            if next.locale.starts_with("zh") {
                                "未能确认外观设置已保存"
                            } else {
                                "Could not confirm appearance changes"
                            }
                            .into(),
                        );
                    });
                }
            }
            if save_preferences(rpc, bridge, &next).await.is_err() {
                fail("部分设置未保存，请重新加载后重试");
            }
        }
        AppCommand::SetLocale(locale) => {
            if rpc.set_locale(&locale).await.is_ok() {
                bridge.update_snapshot(|s| {
                    s.locale = locale.clone();
                    s.settings_state.locale = locale;
                })
            } else {
                fail("语言未保存 / Language was not saved")
            }
        }
        AppCommand::SetDefaultRuntimeInstance(instance_id) => {
            let rev = bridge.snapshot().runtime_directory.revision;
            if !rpc
                .runtime_set_default(&instance_id, Some(rev))
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::InstallManagedRuntime { manifest_id } => {
            if !rpc
                .runtime_install(&manifest_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::SaveRuntime {
            revision,
            mut instance,
        } => {
            if instance.get("instanceId").is_none() {
                instance["instanceId"] = json!(next_operation_id("engine"));
            }
            if !rpc
                .runtime_upsert(revision, instance)
                .await
                .is_ok_and(|receipt| receipt["revision"].is_u64())
            {
                fail("引擎未保存，请检查路径和配置后重试")
            }
        }
        AppCommand::DeleteRuntime { revision, id } => {
            if !rpc
                .runtime_delete(revision, &id)
                .await
                .is_ok_and(|receipt| receipt["revision"].is_u64())
            {
                fail("引擎未删除，请刷新后重试")
            }
        }
        AppCommand::ReleaseIdleRuntimePool => {
            if !rpc
                .runtime_pool_release_all()
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::SaveProvider(provider) => {
            let is_new_draft = provider.id.starts_with("prov-custom-");
            if is_new_draft {
                let mut payload = serde_json::Map::new();
                payload.insert("name".to_owned(), json!(provider.name));
                payload.insert("channelId".to_owned(), json!(provider.channel_id));
                payload.insert("provider".to_owned(), json!("openai_compatible"));
                payload.insert("baseUrl".to_owned(), json!(provider.base_url));
                payload.insert("authMethod".to_owned(), json!(provider.auth_method));
                if !provider.api_key_masked.trim().is_empty()
                    && !provider.api_key_masked.contains('•')
                    && !provider.api_key_masked.contains('*')
                {
                    payload.insert("apiKey".to_owned(), json!(provider.api_key_masked.trim()));
                }
                if let Some(first_model) = provider.models.first() {
                    payload.insert("model".to_owned(), json!(first_model));
                }
                if !rpc
                    .llm_provider_add(Value::Object(payload))
                    .await
                    .as_ref()
                    .is_ok_and(confirmed)
                {
                    fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
                }
            } else {
                let mut patch = serde_json::Map::new();
                patch.insert("name".to_owned(), json!(provider.name));
                patch.insert("baseUrl".to_owned(), json!(provider.base_url));
                let trimmed_key = provider.api_key_masked.trim();
                // Only send `apiKey` when the user actually typed a new unmasked key.
                if !trimmed_key.is_empty()
                    && !trimmed_key.contains('•')
                    && !trimmed_key.contains('*')
                {
                    patch.insert("apiKey".to_owned(), json!(trimmed_key));
                }
                if !rpc
                    .llm_provider_update(json!({
                        "id": provider.id,
                        "patch": Value::Object(patch),
                    }))
                    .await
                    .as_ref()
                    .is_ok_and(confirmed)
                {
                    fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
                }
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::RemoveProvider(provider_id) => {
            let group_id = bridge
                .snapshot()
                .providers
                .iter()
                .find(|p| p.id == provider_id || p.group_id == provider_id)
                .map(|p| p.group_id.clone())
                .unwrap_or_else(|| provider_id.clone());
            if !rpc
                .llm_provider_remove_group(&group_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("未能删除服务商 / Provider removal unconfirmed")
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::TestProvider(provider_id) => match rpc.llm_provider_test(&provider_id).await {
            Ok(val) => {
                let ok = val
                    .get("ok")
                    .or_else(|| val.get("success"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let latency = val
                    .get("latencyMs")
                    .or_else(|| val.get("elapsedMs"))
                    .and_then(Value::as_u64);
                let err_msg = val
                    .get("error")
                    .or_else(|| val.get("message"))
                    .and_then(Value::as_str);
                let summary = if ok {
                    match latency {
                        Some(ms) => format!("连通性校验通过 · {ms}ms"),
                        None => "连通性校验通过".to_owned(),
                    }
                } else {
                    format!(
                        "连通失败：{}",
                        err_msg.unwrap_or("请检查接口地址与 API 密钥")
                    )
                };
                bridge.update_snapshot(|s| {
                    if let Some(p) = s.providers.iter_mut().find(|p| {
                        p.id == provider_id
                            || p.group_id == provider_id
                            || p.model_entries.iter().any(|m| m.id == provider_id)
                    }) {
                        p.connected = ok;
                        p.last_test_summary = Some(summary);
                    }
                });
            }
            Err(err) => {
                bridge.update_snapshot(|s| {
                    if let Some(p) = s.providers.iter_mut().find(|p| {
                        p.id == provider_id
                            || p.group_id == provider_id
                            || p.model_entries.iter().any(|m| m.id == provider_id)
                    }) {
                        p.last_test_summary = Some(format!("测试失败：{err}"));
                    }
                });
            }
        },
        AppCommand::AddProviderModel {
            group_id,
            model,
            label,
        } => {
            let mut patch = serde_json::Map::new();
            patch.insert("model".to_owned(), json!(model.trim()));
            if let Some(lbl) = label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                patch.insert("modelLabel".to_owned(), json!(lbl));
            }
            if !rpc
                .llm_provider_add_model(&group_id, Value::Object(patch))
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::RemoveProviderModel { provider_id, .. } => {
            if !rpc
                .llm_provider_remove(&provider_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::SetDefaultProviderModel { provider_id, .. } => {
            if !rpc
                .llm_provider_set_default(&provider_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::FetchProviderModels {
            provider_id,
            group_id,
        } => {
            if let Ok(val) = rpc.llm_models_list(&provider_id, true).await {
                let fetched_count = val
                    .get("models")
                    .or_else(|| val.get("items"))
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                bridge.update_snapshot(|s| {
                    if let Some(p) = s
                        .providers
                        .iter_mut()
                        .find(|p| p.group_id == group_id || p.id == provider_id)
                    {
                        p.last_test_summary = Some(if fetched_count > 0 {
                            format!("远端模型目录同步完成 · 发现 {fetched_count} 个可用模型")
                        } else {
                            "已刷新模型目录".to_owned()
                        });
                    }
                });
            }
        }
        AppCommand::StartOAuthFlow {
            domain, target_id, ..
        } => {
            let result = if domain == "mcp" {
                rpc.mcp_oauth_start(&target_id).await
            } else {
                rpc.llm_oauth_start(json!({"id":target_id})).await
            };
            if !result.as_ref().is_ok_and(confirmed) {
                fail("登录启动失败 / Sign-in could not start")
            }
        }
        AppCommand::CancelOAuthFlow { session_id } => {
            let Some(session) = bridge
                .snapshot()
                .oauth_session
                .filter(|s| session_id.as_ref().is_none_or(|id| *id == s.session_id))
            else {
                return;
            };
            let id = Some(session.session_id.as_str());
            let result = if session.domain == "mcp" {
                rpc.mcp_oauth_cancel(id).await
            } else {
                rpc.llm_oauth_cancel(id).await
            };
            if result.as_ref().is_ok_and(confirmed) {
                bridge.update_snapshot(|s| s.oauth_session = None)
            } else {
                fail("取消未确认 / Cancellation unconfirmed")
            }
        }
        AppCommand::SaveChannelBudget {
            provider_id,
            monthly_limit,
            ..
        } => {
            let (group_id, rev) = bridge
                .snapshot()
                .providers
                .iter()
                .find(|p| p.id == provider_id || p.group_id == provider_id)
                .map(|p| (p.group_id.clone(), p.budget_revision.clone()))
                .unwrap_or_else(|| (provider_id.clone(), String::new()));
            let trimmed = monthly_limit.trim();
            if let Ok(limit_num) = trimmed.parse::<f64>()
                && limit_num > 0.0
            {
                let limit_str = format!("{limit_num:.2}");
                if let Ok(saved) = rpc
                    .usage_save_channel_budget(
                        &group_id,
                        &rev,
                        json!({
                            "enabled": true,
                            "monthlyLimitUsd": limit_str,
                        }),
                    )
                    .await
                {
                    let refreshed = rpc.usage_channel_budget(&group_id).await.ok();
                    bridge.update_snapshot(|s| {
                        if let Some(p) = s
                            .providers
                            .iter_mut()
                            .find(|p| p.group_id == group_id || p.id == provider_id)
                        {
                            apply_channel_budget_response(p, &saved);
                            if let Some(ref val) = refreshed {
                                apply_channel_budget_response(p, val);
                            }
                        }
                    });
                }
            }
        }
        AppCommand::UpdateModelRouting { slot_id, binding } => {
            let runtime_id = if binding.kind == "peer" {
                "local:peer"
            } else if let Some(id) = binding.instance_id.as_deref() {
                id
            } else {
                fail("请选择执行引擎");
                return;
            };
            let model = binding.model.as_deref().unwrap_or_default();
            let target =
                json!({"runtimeId":runtime_id,"modelId":model,"reasoningEffort":binding.effort});
            let patch = if slot_id == "primary" || slot_id == "fallback" {
                let Ok(current) = rpc.model_routing_get().await else {
                    fail("无法读取当前分工，请重试");
                    return;
                };
                let mut strong = current
                    .pointer("/routing/tiers/strong")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if slot_id == "primary" {
                    strong["primary"] = json!(model);
                    strong["primaryTarget"] = target;
                } else {
                    strong["fallbacks"] = json!([model]);
                    strong["fallbackTargets"] = json!([target]);
                }
                json!({"tiers":{"strong":strong}})
            } else {
                json!({"roles":{(slot_id):{"mode":"fixed","target":target}}})
            };
            if !rpc
                .model_routing_update(patch)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::SetComputerUseEnabled(enabled) => {
            let (rev, mut policy_obj) = {
                let snap = bridge.snapshot();
                let rev = snap.security_state.computer_use_revision;
                let base = snap
                    .security_state
                    .computer_use_policy_raw
                    .unwrap_or_else(|| json!({ "enabled": false }));
                (rev, base)
            };
            if let Some(obj) = policy_obj.as_object_mut() {
                obj.insert("enabled".to_owned(), json!(enabled));
            }
            if let Ok(updated) = rpc
                .computer_use_policy_update(json!({
                    "version": 1,
                    "expectedRevision": rev,
                    "policy": policy_obj,
                }))
                .await
            {
                bridge.update_snapshot(|s| {
                    decode_security_center_extras(
                        &mut s.security_state,
                        None,
                        None,
                        Some(&updated),
                    );
                });
            } else {
                fail("未能更改电脑控制设置 / Could not change computer control settings")
            }
        }
        AppCommand::TriggerComputerUseEmergencyStop => {
            if rpc
                .computer_use_emergency_stop()
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                bridge.update_snapshot(|s| s.security_state.emergency_stop_triggered = true)
            } else {
                fail("急停未确认 / Emergency stop unconfirmed")
            }
        }
        AppCommand::RevokeVaultRule(rule_id) => {
            let rev = bridge
                .snapshot()
                .security_state
                .approval_rules
                .iter()
                .find(|r| r.rule_id == rule_id)
                .map(|r| r.revision)
                .unwrap_or(0);
            let op_id = next_operation_id("revoke-rule");
            if !rpc
                .vault_rule_revoke(&rule_id, rev, &op_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::SetRemoteAccessConfig {
            enabled,
            lan_discovery_enabled,
            relay_enabled,
            relay_url,
        } => {
            let expected_rev = bridge.snapshot().remote_access.revision;
            let clean_relay = if relay_enabled && !relay_url.trim().is_empty() {
                json!(relay_url.trim())
            } else {
                Value::Null
            };
            if let Ok(updated) = rpc
                .remote_access_set_config(json!({
                    "expectedRevision": expected_rev,
                    "enabled": enabled,
                    "lanDiscoveryEnabled": lan_discovery_enabled,
                    "relayUrl": clean_relay,
                }))
                .await
            {
                bridge.update_snapshot(|s| {
                    if let Some(rev) = updated.get("revision").and_then(Value::as_u64) {
                        s.remote_access.revision = rev;
                    }
                });
            } else {
                fail("远程访问设置未保存 / Remote access settings not saved")
            }
        }
        AppCommand::CreateRemotePairing => {
            if let Ok(val) = rpc.remote_access_create_pairing().await
                && let Some(uri) = val.get("uri").and_then(Value::as_str)
            {
                let (Some(id), Some(ttl)) = (val["pairingId"].as_str(), val["ttlMs"].as_u64())
                else {
                    fail("配对信息不完整，请重试");
                    return;
                };
                let pairing_id = id.to_owned();
                bridge.update_snapshot(|s| {
                    s.remote_access.active_pairing = Some(RemotePairingSession {
                        pairing_id,
                        uri: uri.to_owned(),
                        fingerprint_6digit: String::new(),
                        expires_in_secs: ttl / 1000,
                        confirmed: false,
                    });
                });
            } else {
                fail("无法创建配对 / Could not create pairing")
            }
        }
        AppCommand::RevokeRemoteDevice(device_id) => {
            if !rpc
                .remote_access_revoke_device(&device_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::UpdateBotProfile {
            workspace_id,
            display_name,
            role,
            avatar,
            runtime_binding,
            ..
        } => {
            let mut patch = serde_json::Map::new();
            patch.insert("workspaceId".to_owned(), json!(workspace_id));
            if let Some(name) = display_name {
                patch.insert("displayName".to_owned(), json!(name));
            }
            if let Some(r) = role {
                patch.insert("role".to_owned(), json!(r));
            }
            // `project.profile.update` strictly accepts `{ shape, color, head?, neck?, backdrop? }`
            // for `avatarParts` (without `"kind"` or `"variant"`).
            if let Some(BotAvatarModel::Generated {
                shape,
                color,
                head,
                neck,
                backdrop,
                ..
            }) = avatar
            {
                let mut parts = serde_json::Map::new();
                parts.insert("shape".to_owned(), json!(shape));
                parts.insert("color".to_owned(), json!(color));
                if let Some(h) = head {
                    parts.insert("head".to_owned(), json!(h));
                }
                if let Some(n) = neck {
                    parts.insert("neck".to_owned(), json!(n));
                }
                if let Some(b) = backdrop {
                    parts.insert("backdrop".to_owned(), json!(b));
                }
                patch.insert("avatarParts".to_owned(), Value::Object(parts));
            }
            if let Some(rt) = runtime_binding {
                patch.insert("runtimeBinding".to_owned(), json!(rt.sanitized_for_rpc()));
            }
            if !rpc
                .update_bot_profile(Value::Object(patch))
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::LoadBotMemory(workspace_id) => refresh_memory(rpc, bridge, workspace_id).await,
        AppCommand::SetBotMemorySwitches {
            workspace_id,
            global_enabled,
            project_enabled,
        } => {
            let Some(memory) = bridge.snapshot().bot_memories.remove(&workspace_id) else {
                fail("请先刷新记忆设置");
                return;
            };
            if !rpc
                .project_memory_set_switches(
                    &workspace_id,
                    global_enabled,
                    project_enabled,
                    &memory,
                )
                .await
                .is_ok_and(|r| r["ok"] == true)
            {
                fail("记忆设置未确认，请刷新后重试");
            }
            refresh_memory(rpc, bridge, workspace_id).await;
        }
        AppCommand::ResolveBotMemoryCandidate {
            workspace_id,
            candidate_id,
            approve,
        } => {
            let Some(revision) = bridge
                .snapshot()
                .bot_memories
                .get(&workspace_id)
                .and_then(|m| m.candidates.iter().find(|c| c.candidate_id == candidate_id))
                .map(|c| c.revision)
            else {
                fail("记忆建议已变更，请刷新后重试");
                return;
            };
            if !rpc
                .memory_candidate_resolve(
                    &workspace_id,
                    &candidate_id,
                    revision,
                    if approve { "project" } else { "ignore" },
                )
                .await
                .is_ok_and(|r| r["ok"] == true)
            {
                fail("记忆建议处理未确认，请刷新后重试");
            }
            refresh_memory(rpc, bridge, workspace_id).await;
        }
        AppCommand::CreateOnboardingBot {
            display_name,
            folder_path,
            ..
        } => {
            if let Some(path) = folder_path {
                if rpc.create_folder_bot(&display_name, &path).await.is_err() {
                    fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
                }
            } else {
                if rpc.create_managed_bot(&display_name).await.is_err() {
                    fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
                }
            }
        }
        AppCommand::CreateAutomation(item) => {
            let op_id = next_operation_id("routine-create");
            if !rpc
                .routine_create(json!({
                    "operationId": op_id,
                    "definition": {
                        "name": item.title,
                        "prompt": item.prompt,
                        "targetKind": "bot",
                        "targetId": if item.workspace_id.is_empty() { "__global__" } else { item.workspace_id.as_str() },
                        "trigger": {
                            "kind": "cron",
                            "expression": item.cron_expr,
                            "timezone": item.timezone,
                        },
                        "enabled": !item.paused,
                        "outputMode":"chat_only",
                        "misfirePolicy":"skip_to_next",
                    }
                }))
                .await.as_ref().is_ok_and(confirmed){fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")}
        }
        AppCommand::ToggleAutomationPaused { routine_id, paused } => {
            let Some(item) = bridge
                .snapshot()
                .automations
                .routines
                .into_iter()
                .find(|r| r.id == routine_id)
            else {
                fail("任务已变更 / Refresh tasks");
                return;
            };
            if !rpc
                .toggle_routine(
                    &routine_id,
                    item.revision,
                    !paused,
                    &next_operation_id("toggle"),
                )
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("任务未更改 / Task change unconfirmed")
            }
            refresh_automations(rpc, bridge).await;
        }
        AppCommand::ToggleAllAutomations(paused) => {
            if !rpc
                .routines_set_paused(paused)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("暂停状态未确认 / Pause change unconfirmed")
            }
            refresh_automations(rpc, bridge).await;
        }
        AppCommand::RunAutomationNow(routine_id) => {
            let rev = bridge
                .snapshot()
                .automations
                .routines
                .iter()
                .find(|r| r.id == routine_id)
                .map(|r| r.revision)
                .unwrap_or(0);
            let op_id = next_operation_id("routine-run");
            if !rpc
                .routine_run_now(&routine_id, rev, &op_id)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::ToggleSkillEnabled { skill_id, enabled } => {
            if !rpc
                .skill_set_enabled(&skill_id, enabled)
                .await
                .as_ref()
                .is_ok_and(confirmed)
            {
                fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
            }
        }
        AppCommand::InstallMarketSkill {
            market,
            slug,
            workspace_id,
        } => {
            if market == "qoder" {
                if !rpc
                    .skills_qoder_install(&slug, workspace_id.as_deref())
                    .await
                    .as_ref()
                    .is_ok_and(confirmed)
                {
                    fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
                }
            } else {
                if !rpc
                    .skills_skillhub_install(&slug, workspace_id.as_deref())
                    .await
                    .as_ref()
                    .is_ok_and(confirmed)
                {
                    fail("操作未确认，请刷新后重试 / Change unconfirmed. Refresh and retry.")
                }
            }
        }
        AppCommand::ToggleMcpServerEnabled { server_id, enabled } => {
            if rpc.mcp_set_enabled(&server_id, enabled).await.is_err() {
                fail("服务状态未确认 / Server change unconfirmed")
            }
            refresh_servers(rpc, bridge).await;
        }
        AppCommand::RefreshMcpServer(server_id) => {
            if rpc.mcp_refresh_manifest(&server_id).await.is_err() {
                fail("刷新失败 / Refresh failed")
            }
            refresh_servers(rpc, bridge).await;
        }
        _ => fail("此操作暂不可用 / This action is unavailable"),
    }
    if refresh {
        hydrate_wave4_domains_rpc(rpc, bridge).await;
    }
}

/// Hydrates a complete, realistic Wave 4 verification fixture preserving live Core metadata
/// for L1 Headless verification and L2 2x Retina visual QA captures.
pub fn apply_wave4_verification_fixture(snapshot: &mut RuntimeSnapshot) {
    apply_wave3_verification_fixture(snapshot);

    snapshot.settings_state = FullSettingsState {
        locale: "zh-CN".to_owned(),
        reply_language: "auto".to_owned(),
        appearance_mode: SettingsAppearanceMode::Light,
        glass_opacity: 76,
        body_font_size: 14,
        code_font_size: 13,
        diff_style: AppearanceDiffStyle::Unified,
        default_worktree_base: "PeerAgent/v0.2.0-rc1-train".to_owned(),
        git_branch_prefix: "feat/".to_owned(),
        system_instructions:
            "保持中文简洁表达，修改代码前先核对架构决策与视觉体验规范，输出可验证的命令证据。"
                .to_owned(),
        global_rules_revision: "rev-w4-1".to_owned(),
        memory_markdown_dir: "~/.peer-agent/memory".to_owned(),
        memory_auto_organize: true,
        memory_preference_learning: true,
        update_channel: UpdateChannelPreference::Beta,
        shortcuts: default_shortcut_bindings(),
    };

    snapshot.runtime_directory = RuntimeDirectoryState {
        manifests: vec![],
        configured: vec![],
        load_failed: false,
        default_instance_id: "local:peer".to_owned(),
        revision: 1,
        active_pool_processes: 2,
        idle_pool_processes: 1,
        last_install_status: None,
        entries: vec![
            RuntimeDirectoryEntry {
                instance_id: "local:peer".to_owned(),
                kind: "peer".to_owned(),
                acp_product_id: None,
                display_name: "Peer Core".to_owned(),
                version_label: "v0.2.0-rc.1".to_owned(),
                protocol_label: "内置引擎".to_owned(),
                status_label: "已就绪".to_owned(),
                admitted: true,
                is_builtin: true,
                is_default: true,
                auth_mode_label: "Peer Core · 订阅与账本".to_owned(),
                binary_path: Some("peer-native (in-process)".to_owned()),
                config_dir: Some("~/.peer-agent".to_owned()),
                idle_release_minutes: 15,
                managed_install_supported: false,
                cli_missing: false,
                diagnostic: None,
                models: vec![
                    "claude-sonnet-4-5".to_owned(),
                    "gpt-5.4-codex".to_owned(),
                    "glm-4.7-plus".to_owned(),
                    "grok-4-code".to_owned(),
                ],
                efforts: vec![
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                    "xhigh".to_owned(),
                ],
            },
            RuntimeDirectoryEntry {
                instance_id: "local:codex".to_owned(),
                kind: "codex".to_owned(),
                acp_product_id: Some("codex-acp".to_owned()),
                display_name: "Codex".to_owned(),
                version_label: "v0.42.0".to_owned(),
                protocol_label: "ACP".to_owned(),
                status_label: "已连接".to_owned(),
                admitted: true,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "ChatGPT OAuth · 独立窗口配额".to_owned(),
                binary_path: Some("/usr/local/bin/codex".to_owned()),
                config_dir: Some("~/.codex".to_owned()),
                idle_release_minutes: 10,
                managed_install_supported: true,
                cli_missing: false,
                diagnostic: None,
                models: vec!["gpt-5.4-codex".to_owned(), "o4-mini-codex".to_owned()],
                efforts: vec![
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                    "xhigh".to_owned(),
                ],
            },
            RuntimeDirectoryEntry {
                instance_id: "local:claude_code".to_owned(),
                kind: "claude_code".to_owned(),
                acp_product_id: Some("claude-acp".to_owned()),
                display_name: "Claude Code".to_owned(),
                version_label: "v1.0.88".to_owned(),
                protocol_label: "ACP".to_owned(),
                status_label: "已连接".to_owned(),
                admitted: true,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "Anthropic 订阅 · 5h + 周额度".to_owned(),
                binary_path: Some("/usr/local/bin/claude".to_owned()),
                config_dir: Some("~/.claude".to_owned()),
                idle_release_minutes: 10,
                managed_install_supported: true,
                cli_missing: false,
                diagnostic: None,
                models: vec!["claude-sonnet-4-5".to_owned(), "claude-opus-4-1".to_owned()],
                efforts: vec!["medium".to_owned(), "high".to_owned(), "max".to_owned()],
            },
            RuntimeDirectoryEntry {
                instance_id: "local:gemini".to_owned(),
                kind: "acp".to_owned(),
                acp_product_id: Some("gemini".to_owned()),
                display_name: "Gemini CLI".to_owned(),
                version_label: "v0.19.2".to_owned(),
                protocol_label: "ACP".to_owned(),
                status_label: "未安装".to_owned(),
                admitted: false,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "Google OAuth".to_owned(),
                binary_path: None,
                config_dir: Some("~/.gemini".to_owned()),
                idle_release_minutes: 10,
                managed_install_supported: true,
                cli_missing: true,
                diagnostic: Some("未在 PATH 检测到可执行文件，支持一键受管部署。".to_owned()),
                models: Vec::new(),
                efforts: Vec::new(),
            },
            RuntimeDirectoryEntry {
                instance_id: "local:qoder".to_owned(),
                kind: "acp".to_owned(),
                acp_product_id: Some("qoder".to_owned()),
                display_name: "Qoder".to_owned(),
                version_label: "v1.4.0".to_owned(),
                protocol_label: "ACP".to_owned(),
                status_label: "已连接".to_owned(),
                admitted: true,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "本机 CLI 凭据".to_owned(),
                binary_path: Some("/usr/local/bin/qoder".to_owned()),
                config_dir: Some("~/.qoder".to_owned()),
                idle_release_minutes: 10,
                managed_install_supported: true,
                cli_missing: false,
                diagnostic: None,
                models: vec!["qoder-pro".to_owned()],
                efforts: vec!["medium".to_owned(), "high".to_owned()],
            },
        ],
    };

    snapshot.providers = vec![
        LlmProviderRecord {
            id: "prov-openai-oauth".to_owned(),
            group_id: "grp-openai".to_owned(),
            name: "ChatGPT / Codex 订阅".to_owned(),
            channel_id: "openai".to_owned(),
            service_template_id: None,
            protocol: "openai_responses".to_owned(),
            auth_method: "oauth_chatgpt".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key_configured: true,
            api_key_masked: "oauth-session-active".to_owned(),
            is_default: true,
            connected: true,
            model_count: 2,
            models: vec!["gpt-5.4-codex".to_owned(), "o4-mini-codex".to_owned()],
            model_entries: vec![
                LlmChannelModelEntry {
                    id: "prov-openai-oauth".to_owned(),
                    model: "gpt-5.4-codex".to_owned(),
                    label: "gpt-5.4-codex".to_owned(),
                    enabled: true,
                    is_default: true,
                    supports_reasoning: true,
                    ..Default::default()
                },
                LlmChannelModelEntry {
                    id: "prov-openai-oauth-mini".to_owned(),
                    model: "o4-mini-codex".to_owned(),
                    label: "o4-mini-codex".to_owned(),
                    enabled: true,
                    is_default: false,
                    supports_reasoning: true,
                    ..Default::default()
                },
            ],
            supports_oauth: true,
            oauth_flow: Some("pkce".to_owned()),
            oauth_status: Some("connected".to_owned()),
            last_test_summary: Some("已连接 · 订阅授权有效".to_owned()),
            monthly_budget_limit: Some("120.00".to_owned()),
            estimated_spend_usd: Some("23.24".to_owned()),
            budget_percent_used: Some(19),
            budget_currency: "USD".to_owned(),
            budget_revision: "b-rev-1".to_owned(),
            billing_portal_url: Some("https://platform.openai.com/usage".to_owned()),
            last_calibration_note: Some("隔离账单校准：已同步 12 月账单基线".to_owned()),
        },
        LlmProviderRecord {
            id: "prov-zhipu-glm".to_owned(),
            group_id: "grp-glm".to_owned(),
            name: "智谱 GLM 编码套餐".to_owned(),
            channel_id: "glm-coding-plan".to_owned(),
            service_template_id: None,
            protocol: "openai_compatible".to_owned(),
            auth_method: "api_key".to_owned(),
            base_url: "https://open.bigmodel.cn/api/paas/v4".to_owned(),
            api_key_configured: true,
            api_key_masked: "sk-glm-••••••••9021".to_owned(),
            is_default: false,
            connected: true,
            model_count: 2,
            models: vec!["glm-4.7-plus".to_owned(), "glm-4.7-flash".to_owned()],
            model_entries: vec![
                LlmChannelModelEntry {
                    id: "prov-zhipu-glm".to_owned(),
                    model: "glm-4.7-plus".to_owned(),
                    label: "glm-4.7-plus".to_owned(),
                    enabled: true,
                    is_default: false,
                    ..Default::default()
                },
                LlmChannelModelEntry {
                    id: "prov-zhipu-glm-flash".to_owned(),
                    model: "glm-4.7-flash".to_owned(),
                    label: "glm-4.7-flash".to_owned(),
                    enabled: true,
                    is_default: false,
                    ..Default::default()
                },
            ],
            supports_oauth: false,
            oauth_flow: None,
            oauth_status: None,
            last_test_summary: Some("连通性校验通过 · 96ms".to_owned()),
            monthly_budget_limit: Some("299.00".to_owned()),
            estimated_spend_usd: None,
            budget_percent_used: None,
            budget_currency: "CNY".to_owned(),
            budget_revision: "b-rev-2".to_owned(),
            billing_portal_url: Some("https://bigmodel.cn/finance-center".to_owned()),
            last_calibration_note: None,
        },
        LlmProviderRecord {
            id: "prov-xai-grok".to_owned(),
            group_id: "grp-grok".to_owned(),
            name: "Grok 订阅".to_owned(),
            channel_id: "xai".to_owned(),
            service_template_id: None,
            protocol: "openai_compatible".to_owned(),
            auth_method: "oauth_grok".to_owned(),
            base_url: "https://api.x.ai/v1".to_owned(),
            api_key_configured: true,
            api_key_masked: "device-token-active".to_owned(),
            is_default: false,
            connected: true,
            model_count: 1,
            models: vec!["grok-4-code".to_owned()],
            model_entries: vec![LlmChannelModelEntry {
                id: "prov-xai-grok".to_owned(),
                model: "grok-4-code".to_owned(),
                label: "grok-4-code".to_owned(),
                enabled: true,
                is_default: false,
                ..Default::default()
            }],
            supports_oauth: true,
            oauth_flow: Some("device_code".to_owned()),
            oauth_status: Some("connected".to_owned()),
            last_test_summary: Some("已连接 · 设备码授权有效".to_owned()),
            monthly_budget_limit: Some("60.00".to_owned()),
            estimated_spend_usd: None,
            budget_percent_used: None,
            budget_currency: "USD".to_owned(),
            budget_revision: "b-rev-3".to_owned(),
            billing_portal_url: Some("https://console.x.ai/billing".to_owned()),
            last_calibration_note: None,
        },
    ];

    snapshot.model_routing = ModelRoutingState {
        primary: RuntimeBinding {
            kind: "peer".to_owned(),
            instance_id: Some("local:peer".to_owned()),
            model: Some("claude-sonnet-4-5".to_owned()),
            effort: Some("high".to_owned()),
            acp_product_id: None,
        },
        fallback: Some(RuntimeBinding {
            kind: "codex".to_owned(),
            instance_id: Some("local:codex".to_owned()),
            model: Some("gpt-5.4-codex".to_owned()),
            effort: Some("medium".to_owned()),
            acp_product_id: Some("codex-acp".to_owned()),
        }),
        roles: vec![
            ModelRoutingRoleEntry {
                role_id: "project_agent".to_owned(),
                label_zh: "主对话与项目统筹".to_owned(),
                label_en: "Primary project agent".to_owned(),
                description_zh: "负责主对话规划、需求澄清与任务书编排".to_owned(),
                description_en: "Handles direct chat, scoping, and matter planning".to_owned(),
                binding: RuntimeBinding {
                    kind: "peer".to_owned(),
                    instance_id: Some("local:peer".to_owned()),
                    model: Some("claude-sonnet-4-5".to_owned()),
                    effort: Some("high".to_owned()),
                    acp_product_id: None,
                },
            },
            ModelRoutingRoleEntry {
                role_id: "session_worker".to_owned(),
                label_zh: "后台执行与代码修改".to_owned(),
                label_en: "Background execution worker".to_owned(),
                description_zh: "在隔离工作树内完成多文件编辑与测试修复".to_owned(),
                description_en: "Executes multi-file edits and tests inside isolated worktrees"
                    .to_owned(),
                binding: RuntimeBinding {
                    kind: "codex".to_owned(),
                    instance_id: Some("local:codex".to_owned()),
                    model: Some("gpt-5.4-codex".to_owned()),
                    effort: Some("xhigh".to_owned()),
                    acp_product_id: Some("codex-acp".to_owned()),
                },
            },
            ModelRoutingRoleEntry {
                role_id: "verifier".to_owned(),
                label_zh: "核验与代码审阅".to_owned(),
                label_en: "Verification & code review".to_owned(),
                description_zh: "只读检查差异、静态规范与测试覆盖证据".to_owned(),
                description_en: "Read-only verification of diffs, gates, and test evidence"
                    .to_owned(),
                binding: RuntimeBinding {
                    kind: "claude_code".to_owned(),
                    instance_id: Some("local:claude_code".to_owned()),
                    model: Some("claude-sonnet-4-5".to_owned()),
                    effort: Some("medium".to_owned()),
                    acp_product_id: Some("claude-acp".to_owned()),
                },
            },
        ],
    };

    let mut quota_channels = vec![
        QuotaChannelCard {
            id: "ch-glm".to_owned(),
            name: "智谱 GLM 编码套餐".to_owned(),
            channel_id: "glm".to_owned(),
            runtime_kind: "peer".to_owned(),
            plan_tier: Some("Coding Pro".to_owned()),
            freshness: "fresh".to_owned(),
            effective_availability_pct: Some(18),
            balance_display: Some("¥214.60".to_owned()),
            currency: "CNY".to_owned(),
            health: QuotaHealth::Warn,
            summary_line: "5h 窗口余量 18%（偏紧） · 周额度充裕".to_owned(),
            windows: vec![
                QuotaWindowItem {
                    id: "glm-5h".to_owned(),
                    label: "5 小时滚动窗口".to_owned(),
                    window_kind: "rolling_5h".to_owned(),
                    remaining_pct: Some(18),
                    reset_countdown: "1小时 42分后重置".to_owned(),
                    reset_at_iso: Some("2026-12-20T15:00:00+08:00".to_owned()),
                    detail_note: Some("已用 82% · 优先消耗 5h 滚动配额".to_owned()),
                    health: QuotaHealth::Warn,
                    is_bottleneck: true,
                },
                QuotaWindowItem {
                    id: "glm-weekly".to_owned(),
                    label: "每周总额度".to_owned(),
                    window_kind: "weekly".to_owned(),
                    remaining_pct: Some(74),
                    reset_countdown: "4天 11小时后重置".to_owned(),
                    reset_at_iso: Some("2026-12-25T00:00:00+08:00".to_owned()),
                    detail_note: Some("5h 与周维度独立计量".to_owned()),
                    health: QuotaHealth::Ok,
                    is_bottleneck: false,
                },
            ],
        },
        QuotaChannelCard {
            id: "ch-codex".to_owned(),
            name: "Codex (ChatGPT Plus)".to_owned(),
            channel_id: "codex".to_owned(),
            runtime_kind: "codex".to_owned(),
            plan_tier: Some("Pro".to_owned()),
            freshness: "fresh".to_owned(),
            effective_availability_pct: Some(62),
            balance_display: None,
            currency: "USD".to_owned(),
            health: QuotaHealth::Ok,
            summary_line: "单窗口独立重置 · 剩余 62%".to_owned(),
            windows: vec![QuotaWindowItem {
                id: "codex-single".to_owned(),
                label: "Codex 独立额度窗口".to_owned(),
                window_kind: "rolling_5h".to_owned(),
                remaining_pct: Some(62),
                reset_countdown: "2小时 18分后重置".to_owned(),
                reset_at_iso: Some("2026-12-20T15:30:00+08:00".to_owned()),
                detail_note: Some("Codex 单窗口独立重置时间".to_owned()),
                health: QuotaHealth::Ok,
                is_bottleneck: true,
            }],
        },
        QuotaChannelCard {
            id: "ch-grok".to_owned(),
            name: "Grok Code".to_owned(),
            channel_id: "grok".to_owned(),
            runtime_kind: "peer".to_owned(),
            plan_tier: Some("SuperGrok".to_owned()),
            freshness: "fresh".to_owned(),
            effective_availability_pct: Some(88),
            balance_display: None,
            currency: "USD".to_owned(),
            health: QuotaHealth::Ok,
            summary_line: "每周周期充裕 · 剩余 88%".to_owned(),
            windows: vec![QuotaWindowItem {
                id: "grok-weekly".to_owned(),
                label: "每周周期窗口".to_owned(),
                window_kind: "weekly".to_owned(),
                remaining_pct: Some(88),
                reset_countdown: "5天 6小时后重置".to_owned(),
                reset_at_iso: Some("2026-12-26T00:00:00+08:00".to_owned()),
                detail_note: Some("按 7 天固定周期刷新".to_owned()),
                health: QuotaHealth::Ok,
                is_bottleneck: true,
            }],
        },
    ];
    sort_quota_channels(&mut quota_channels);

    let daily_points = vec![
        DailyActivityPoint {
            date: "2026-12-14".to_owned(),
            short_label: "12-14".to_owned(),
            total_tokens: 420_000,
            input_tokens: 310_000,
            output_tokens: 110_000,
            cache_read_tokens: 215_000,
            cost_usd_cents: 185,
            calls: 24,
            runtime_kind: "peer".to_owned(),
        },
        DailyActivityPoint {
            date: "2026-12-15".to_owned(),
            short_label: "12-15".to_owned(),
            total_tokens: 685_000,
            input_tokens: 520_000,
            output_tokens: 165_000,
            cache_read_tokens: 390_000,
            cost_usd_cents: 294,
            calls: 39,
            runtime_kind: "codex".to_owned(),
        },
        DailyActivityPoint {
            date: "2026-12-16".to_owned(),
            short_label: "12-16".to_owned(),
            total_tokens: 510_000,
            input_tokens: 380_000,
            output_tokens: 130_000,
            cache_read_tokens: 270_000,
            cost_usd_cents: 212,
            calls: 31,
            runtime_kind: "peer".to_owned(),
        },
        DailyActivityPoint {
            date: "2026-12-17".to_owned(),
            short_label: "12-17".to_owned(),
            total_tokens: 940_000,
            input_tokens: 720_000,
            output_tokens: 220_000,
            cache_read_tokens: 580_000,
            cost_usd_cents: 418,
            calls: 54,
            runtime_kind: "codex".to_owned(),
        },
        DailyActivityPoint {
            date: "2026-12-18".to_owned(),
            short_label: "12-18".to_owned(),
            total_tokens: 760_000,
            input_tokens: 590_000,
            output_tokens: 170_000,
            cache_read_tokens: 460_000,
            cost_usd_cents: 336,
            calls: 42,
            runtime_kind: "claude_code".to_owned(),
        },
        DailyActivityPoint {
            date: "2026-12-19".to_owned(),
            short_label: "12-19".to_owned(),
            total_tokens: 1_120_000,
            input_tokens: 860_000,
            output_tokens: 260_000,
            cache_read_tokens: 710_000,
            cost_usd_cents: 495,
            calls: 63,
            runtime_kind: "peer".to_owned(),
        },
        DailyActivityPoint {
            date: "2026-12-20".to_owned(),
            short_label: "12-20".to_owned(),
            total_tokens: 890_000,
            input_tokens: 680_000,
            output_tokens: 210_000,
            cache_read_tokens: 540_000,
            cost_usd_cents: 384,
            calls: 48,
            runtime_kind: "peer".to_owned(),
        },
    ];

    snapshot.usage_state = UnifiedUsageState {
        channels: quota_channels,
        daily_points,
        attribution: vec![
            UsageAttributionRow {
                label: "claude-sonnet-4-5".to_owned(),
                sub_label: "Peer Core · 主对话与规划".to_owned(),
                tokens: 2_480_000,
                cost_usd_cents: 1120,
                share_pct: 47,
            },
            UsageAttributionRow {
                label: "gpt-5.4-codex".to_owned(),
                sub_label: "Codex ACP · 隔离工作树实现".to_owned(),
                tokens: 1_910_000,
                cost_usd_cents: 860,
                share_pct: 36,
            },
            UsageAttributionRow {
                label: "glm-4.7-plus".to_owned(),
                sub_label: "智谱编码套餐 · 检索与归档".to_owned(),
                tokens: 935_000,
                cost_usd_cents: 344,
                share_pct: 17,
            },
        ],
        heatmap: (1..=28)
            .map(|day| UsageHeatmapCell {
                date: format!("2026-12-{day:02}"),
                level: ((day * 3) % 5) as u8,
                calls: (day * 4) % 55 + 5,
            })
            .collect(),
        total_tokens: 5_325_000,
        total_cost_usd_cents: 2_324,
        total_calls: 301,
        cache_hit_rate_pct: 64,
        currency_catalog: CurrencyRateCatalog::default(),
        data_source_note: "四层本地账本（L1 原始调用 · L2 渠道窗口 · L3 归因汇总 · L4 预算校准）"
            .to_owned(),
    };

    snapshot.security_state = SecurityCenterState {
        computer_use_enabled: false,
        active_hotkey: None,
        emergency_stop_hotkey: "CmdOrCtrl+Shift+.".to_owned(),
        emergency_stop_triggered: false,
        sandbox_hooks: vec![
            "workspace-write-jail".to_owned(),
            "credential-path-deny".to_owned(),
            "network-egress-audit".to_owned(),
        ],
        approval_rules: vec![
            VaultApprovalRuleItem {
                rule_id: "rule-cargo-test".to_owned(),
                scope_label: "Peer-Agent 工作区".to_owned(),
                capability: "local.shell.exec (cargo test / clippy)".to_owned(),
                decision: "自动放行".to_owned(),
                workspace_id: Some("ws-peer-agent".to_owned()),
                created_at: "2026-12-18".to_owned(),
                revision: 1,
            },
            VaultApprovalRuleItem {
                rule_id: "rule-git-read".to_owned(),
                scope_label: "全局只读".to_owned(),
                capability: "local.git.read (status / diff / log)".to_owned(),
                decision: "长期允许".to_owned(),
                workspace_id: None,
                created_at: "2026-12-12".to_owned(),
                revision: 1,
            },
        ],
        templates: vec![
            VaultTemplateRecord {
                template_id: "tpl-strict-readonly".to_owned(),
                name: "只读审阅基线".to_owned(),
                summary: "仅允许文件读取与 Git 差异检查，禁止任何写盘与外部联网".to_owned(),
                rule_count: 4,
            },
            VaultTemplateRecord {
                template_id: "tpl-rust-ci".to_owned(),
                name: "Rust 本地研发基线".to_owned(),
                summary: "允许工作区内 cargo fmt / clippy / test，敏感凭据目录严格隔离".to_owned(),
                rule_count: 6,
            },
        ],
        ..SecurityCenterState::default()
    };

    // ADR 155 default OFF & zero listening!
    snapshot.remote_access = RemoteAccessState {
        unavailable: false,
        enabled: false,
        listening: false,
        host_id: "peer-mac-studio-01".to_owned(),
        revision: 1,
        lan_discovery_enabled: true,
        relay_enabled: false,
        relay_url: "wss://relay.peer-agent.local".to_owned(),
        active_pairing: None,
        devices: vec![RemotePairedDevice {
            device_id: "ios-iphone-16pro".to_owned(),
            name: "主人的 iPhone 16 Pro".to_owned(),
            platform: "iOS 19".to_owned(),
            last_seen: "昨天 22:14".to_owned(),
            transport: "LAN 直连".to_owned(),
        }],
        status_message: Some("默认关闭 · 当前零监听端口".to_owned()),
    };

    snapshot.update_center = UpdateCenterState {
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        channel: UpdateChannelPreference::Beta,
        phase: "up_to_date".to_owned(),
        latest_version: Some("0.2.0-rc.1".to_owned()),
        release_notes: "v0.2.0-rc.1 Wave 4：11 分区全幅设置中心、实时猫猫工坊、四层统一用量、Cmd+K 全局检索、自动化守望与 Skills/Qoder/MCP 能力工作台。".to_owned(),
        last_checked_label: Some("今天 13:00".to_owned()),
        export_path:None, last_exported_diagnostics: None,
    };

    let global_ws = snapshot
        .bots
        .first()
        .map(|b| b.workspace_id.clone())
        .unwrap_or_else(|| "__global__".to_owned());
    snapshot.bot_memories.insert(
        global_ws,
        BotMemoryState {
            settings_revision: String::new(),
            profile_revision: String::new(),
            global_memory_enabled: true,
            project_memory_enabled: true,
            items: vec![
                BotMemoryEntry {
                    id: "mem-1".to_owned(),
                    source_file: "MEMORY.md".to_owned(),
                    title: "双主题视觉一致性原则".to_owned(),
                    excerpt: "设置中心全幅满铺不留左右黑沟、零横线、零蓝色焦点环与零蓝滑块。"
                        .to_owned(),
                    pinned: true,
                    updated_at: "今天 11:40".to_owned(),
                },
                BotMemoryEntry {
                    id: "mem-2".to_owned(),
                    source_file: "topics/native-desktop.md".to_owned(),
                    title: "纯 Rust 原生桌面架构基线".to_owned(),
                    excerpt: "零 QuickJS、零 Electron 壳依赖，进程内直连本地核心。".to_owned(),
                    pinned: false,
                    updated_at: "昨天 19:20".to_owned(),
                },
            ],
            candidates: vec![BotMemoryCandidate {
                revision: 1,
                candidate_id: "cand-qoder".to_owned(),
                topic: "skills-market".to_owned(),
                summary: "保留 Qoder 技能市场标签页并与 SkillHub 共用工作区安装目标选择器。"
                    .to_owned(),
                confidence_label: "高置信度 · 能力工作台规范".to_owned(),
            }],
        },
    );

    snapshot.automations = AutomationCenterState {
        scheduler_paused: false,
        routines: vec![
            AutomationRoutineItem {
                id: "rt-ci-watch".to_owned(),
                title: "三端 CI 绿灯只读守望".to_owned(),
                kind: "watch".to_owned(),
                schedule_label: "每 30 分钟".to_owned(),
                cron_expr: "*/30 * * * *".to_owned(),
                timezone: "Asia/Shanghai".to_owned(),
                workspace_id: "ws-peer-agent".to_owned(),
                workspace_name: "Peer Core 架构师".to_owned(),
                prompt: "检查 macOS / Windows / Linux 流水线状态并仅在出现阻断失败时提醒。"
                    .to_owned(),
                paused: false,
                revision: 1,
                last_run_status: Some("succeeded".to_owned()),
                next_run_label: Some("13:30".to_owned()),
            },
            AutomationRoutineItem {
                id: "rt-daily-digest".to_owned(),
                title: "每日任务书与额度晨报".to_owned(),
                kind: "routine".to_owned(),
                schedule_label: "工作日 09:00".to_owned(),
                cron_expr: "0 9 * * 1-5".to_owned(),
                timezone: "Asia/Shanghai".to_owned(),
                workspace_id: "__global__".to_owned(),
                workspace_name: "Peer".to_owned(),
                prompt: "汇总活跃任务书、未拍板决策与最紧模型渠道余量。".to_owned(),
                paused: false,
                revision: 1,
                last_run_status: Some("succeeded".to_owned()),
                next_run_label: Some("明日 09:00".to_owned()),
            },
        ],
        runs: vec![
            AutomationRunRecord {
                run_id: "run-401".to_owned(),
                routine_id: "rt-ci-watch".to_owned(),
                routine_title: "三端 CI 绿灯只读守望".to_owned(),
                status: "succeeded".to_owned(),
                started_at: "13:00".to_owned(),
                duration_label: "2.4s".to_owned(),
                summary: "Wave 0–3 全部三端 CI 保持全绿，无新增失败项。".to_owned(),
            },
            AutomationRunRecord {
                run_id: "run-400".to_owned(),
                routine_id: "rt-daily-digest".to_owned(),
                routine_title: "每日任务书与额度晨报".to_owned(),
                status: "succeeded".to_owned(),
                started_at: "09:00".to_owned(),
                duration_label: "4.1s".to_owned(),
                summary: "已发送晨报：3 项活跃任务书，智谱 5h 窗口余量 18%。".to_owned(),
            },
        ],
        proposals: vec![AutomationProposalItem {
            conversation_id: String::new(),
            fingerprint: String::new(),
            proposal_id: "prop-contrast-guard".to_owned(),
            bot_name: "Peer Core 架构师".to_owned(),
            title: "夜间 2x Retina 视觉对比度回归检查".to_owned(),
            schedule_label: "每日 02:30".to_owned(),
            timezone: "Asia/Shanghai".to_owned(),
            workspace_id: "ws-peer-agent".to_owned(),
            rationale: "自动执行视觉对比度与界面规范巡检，确保深浅双主题永不退化。".to_owned(),
            read_only_watch: true,
        }],
    };

    snapshot.capabilities = CapabilityWorkbenchState {
        target_workspace_id: "ws-peer-agent".to_owned(),
        last_feedback: None,
        installed_skills: vec![
            InstalledSkillItem {
                skill_id: "skill-rust-audit".to_owned(),
                name: "Rust 安全与零 Panic 审计".to_owned(),
                summary: "自动核查 forbid(unsafe_code)、零 unwrap 与三端 cfg 兼容性。".to_owned(),
                version: "1.3.0".to_owned(),
                source_label: "SkillHub".to_owned(),
                scope_workspace_id: Some("ws-peer-agent".to_owned()),
                enabled: true,
                detail_markdown: "# Rust 安全审计\n\n检查生产源码中是否存在 unwrap/expect/panic 与未审计 unsafe。".to_owned(),
            },
            InstalledSkillItem {
                skill_id: "skill-frost-qa".to_owned(),
                name: "双主题视觉验收检查表".to_owned(),
                summary: "核对 Paper/Obsidian 中性色差、无蓝焦点环与卡片留白层级。".to_owned(),
                version: "2.0.1".to_owned(),
                source_label: "Qoder 市场".to_owned(),
                scope_workspace_id: None,
                enabled: true,
                detail_markdown: "# 视觉验收检查表\n\n覆盖 2x Retina 静默截屏与 WCAG AA >= 4.5:1 检查。".to_owned(),
            },
        ],
        skillhub_categories: vec![
            "全部".to_owned(),
            "研发效率".to_owned(),
            "质量核验".to_owned(),
            "文档写作".to_owned(),
        ],
        skillhub_items: vec![
            MarketplaceSkillItem {
                slug: "git-worktree-hygiene".to_owned(),
                name: "Git 工作树卫生巡检".to_owned(),
                summary: "自动检测陈旧分支、未清理工作树与基线提交偏移。".to_owned(),
                author: "Peer Labs".to_owned(),
                category: "研发效率".to_owned(),
                market_source: "SkillHub".to_owned(),
                downloads_label: "4.8K 安装".to_owned(),
                installed: false,
                detail_markdown: "面向多工作树协作的只读巡检技能。".to_owned(),
            },
            MarketplaceSkillItem {
                slug: "wcag-contrast-inspector".to_owned(),
                name: "WCAG AA 对比度核验器".to_owned(),
                summary: "针对浅色与哑光深色界面自动核算真实文本像素对比度。".to_owned(),
                author: "Frost Design".to_owned(),
                category: "质量核验".to_owned(),
                market_source: "SkillHub".to_owned(),
                downloads_label: "2.3K 安装".to_owned(),
                installed: false,
                detail_markdown: "配合 contrast.py 验证真实渲染像素。".to_owned(),
            },
        ],
        qoder_taxonomies: vec![
            "全部".to_owned(),
            "工程架构".to_owned(),
            "测试发布".to_owned(),
            "代码审阅".to_owned(),
        ],
        qoder_items: vec![
            MarketplaceSkillItem {
                slug: "qoder-pr-evidence-pack".to_owned(),
                name: "PR 实证报告生成器".to_owned(),
                summary: "Qoder 精选：自动归纳提交哈希、门禁结果与测试矩阵。".to_owned(),
                author: "Qoder Official".to_owned(),
                category: "测试发布".to_owned(),
                market_source: "Qoder 市场".to_owned(),
                downloads_label: "12.4K 安装".to_owned(),
                installed: false,
                detail_markdown: "来自 Qoder 技能市场的高频发布工程技能。".to_owned(),
            },
            MarketplaceSkillItem {
                slug: "qoder-architecture-diff-review".to_owned(),
                name: "架构边界变更审阅".to_owned(),
                summary: "比对协议契约、Runtime Projection 与证据链是否维持单轨。".to_owned(),
                author: "Qoder Official".to_owned(),
                category: "工程架构".to_owned(),
                market_source: "Qoder 市场".to_owned(),
                downloads_label: "8.9K 安装".to_owned(),
                installed: false,
                detail_markdown: "守护核心架构边界的 Qoder 市场官方技能。".to_owned(),
            },
        ],
        mcp_servers: vec![
            McpServerRecord {
                server_id: "mcp-github".to_owned(),
                name: "GitHub MCP".to_owned(),
                transport: "streamable_http".to_owned(),
                endpoint_or_command: "https://api.githubcopilot.com/mcp/".to_owned(),
                enabled: true,
                connected: true,
                requires_oauth: true,
                oauth_authorized: true,
                last_status: "已连接 · OAuth 有效".to_owned(),
                projected_tools: vec![
                    McpProjectedTool {
                        name: "github.list_pull_requests".to_owned(),
                        description: "列出仓库 Pull Requests 及 CI 检查状态".to_owned(),
                        visible: true,
                    },
                    McpProjectedTool {
                        name: "github.get_check_runs".to_owned(),
                        description: "读取指定提交的三端流水线结果".to_owned(),
                        visible: true,
                    },
                ],
            },
            McpServerRecord {
                server_id: "mcp-linear".to_owned(),
                name: "Linear Issues MCP".to_owned(),
                transport: "streamable_http".to_owned(),
                endpoint_or_command: "https://mcp.linear.app/sse".to_owned(),
                enabled: true,
                connected: false,
                requires_oauth: true,
                oauth_authorized: false,
                last_status: "需要 OAuth 授权".to_owned(),
                projected_tools: vec![McpProjectedTool {
                    name: "linear.search_issues".to_owned(),
                    description: "按事项编号检索团队任务与状态".to_owned(),
                    visible: true,
                }],
            },
        ],
    };

    // Ensure first bot has a crisp generated avatar for CatAvatarWorkshop visual QA
    if let Some(first) = snapshot.bots.first_mut()
        && first.profile.avatar.is_none()
    {
        first.profile.avatar = Some(crate::ui::cat_avatar::BotAvatarSpec::global_peer().to_model());
    }

    // Ensure bot #1 (`ws-peer-core`) also has a rich live conversation behind the Bot Drawer scrim
    if let Some(second_ws) = snapshot.bots.get(1).map(|b| b.workspace_id.clone())
        && !snapshot.conversations.contains_key(&second_ws)
        && let Some(sample_conv) = snapshot.conversations.values().next().cloned()
    {
        snapshot.conversations.insert(second_ws, sample_conv);
    }
}

/// Applies the deterministic Wave 5 verification fixture (built atop Wave 4) for
/// Tray Popover + Sidebar Download Ring + Native `nsh-updater` Ed25519 Ready State +
/// Passive macOS FDA Drag Guide visual QA.
pub fn apply_wave5_verification_fixture(snapshot: &mut RuntimeSnapshot) {
    apply_wave4_verification_fixture(snapshot);

    // Ensure authentic NeedsYou + Working bot distribution for Tray 3-state preview & popover.
    if let Some(first) = snapshot.bots.first_mut() {
        first.state.needs_you = 1;
        first.state.running = 1;
        first.state.agent_status = Some("running".to_owned());
        first.preview = "等待确认：新版发布说明与变更摘要审阅".to_owned();
    }
    if let Some(second) = snapshot.bots.get_mut(1) {
        second.state.running = 1;
        second.state.agent_status = Some("running".to_owned());
        second.preview = "正在校验新版安装包完整性并准备增量更新".to_owned();
    }
    if let Some(third) = snapshot.bots.get_mut(2) {
        third.state.needs_you = 1;
        third.state.running = 0;
        third.state.agent_status = Some("idle".to_owned());
        third.preview = "需要确认：正式版更新发布说明审阅".to_owned();
    }

    snapshot.update_center.channel = UpdateChannelPreference::Auto;
    snapshot.update_center.current_version = "0.2.0-rc.1".to_owned();
    snapshot.update_center.latest_version = Some("0.2.0".to_owned());
    snapshot.update_center.phase = "ready_to_restart".to_owned();
    snapshot.update_center.last_checked_label =
        Some("刚刚校验通过 · 已自动切换至正式版通道".to_owned());
    snapshot.update_center.release_notes =
        "Peer Agent v0.2.0 正式版：新增系统托盘状态浮窗、全局紧急停止快捷键、系统通知直达与数字签名校验的增量更新体验。".to_owned();

    snapshot.updater_state = crate::updater::UpdaterSnapshot {
        phase: crate::updater::UpdaterPhase::ReadyToRestart,
        channel_preference: crate::updater::UpdateChannelPreference::Auto,
        resolved_channel: Some(crate::updater::ResolvedFeedChannel::Stable),
        graduated_to_stable: true,
        current_version: "0.2.0-rc.1".to_owned(),
        available_version: Some("0.2.0".to_owned()),
        release_notes: Some(snapshot.update_center.release_notes.clone()),
        signature_verified: true,
        delta_available: true,
        used_delta: true,
        fell_back_to_full: false,
        downloaded_bytes: 18_454_937,
        total_bytes: 18_454_937,
        bytes_per_sec: 9_646_899,
        percent_x10: 1000,
        auto_check_enabled: true,
        auto_download: false,
        staged_archive_path: Some(std::path::PathBuf::from(
            "/tmp/peer-agent-updates/peer-update-0.2.0-patched.tar",
        )),
        verified_sha256: Some(
            "7a9c4e21b8f03d61e4b2c9a1d5e8f0273c6a91b4e2f80d3a5c7b9e1f2a4c6d80".to_owned(),
        ),
        last_checked_at_ms: Some(1_766_200_000_000),
        error: None,
    };

    snapshot.os_permissions = crate::platform::permissions::OsPermissionSnapshot {
        platform: "macos".to_owned(),
        fda_state: crate::platform::permissions::PermissionState::Blocked,
        screen_recording_state: crate::platform::permissions::PermissionState::Unknown,
        notifications_state: crate::platform::permissions::PermissionState::Granted,
        items: vec![
            crate::platform::permissions::OsPermissionItem {
                id: "full-disk-access".to_owned(),
                title: "完全磁盘访问".to_owned(),
                detail: "受保护目录当前待授权，启动保持零弹窗静默。".to_owned(),
                state: crate::platform::permissions::PermissionState::Blocked,
                probed_path: Some("~/Library/Safari".to_owned()),
                settings_url: Some(crate::platform::permissions::MACOS_FDA_SETTINGS_URL.to_owned()),
            },
            crate::platform::permissions::OsPermissionItem {
                id: "screen-recording".to_owned(),
                title: "屏幕录制（按需）".to_owned(),
                detail: "仅开启 Computer Use 时按需配置，启动零弹窗。".to_owned(),
                state: crate::platform::permissions::PermissionState::Unknown,
                probed_path: None,
                settings_url: Some(
                    crate::platform::permissions::MACOS_SCREEN_RECORDING_SETTINGS_URL.to_owned(),
                ),
            },
            crate::platform::permissions::OsPermissionItem {
                id: "notifications".to_owned(),
                title: "系统通知".to_owned(),
                detail: "支持任务完成、等你拍板与更新就绪点击直达。".to_owned(),
                state: crate::platform::permissions::PermissionState::Granted,
                probed_path: None,
                settings_url: Some(
                    crate::platform::permissions::MACOS_NOTIFICATIONS_SETTINGS_URL.to_owned(),
                ),
            },
        ],
        drag_target: crate::platform::permissions::FdaDragTarget {
            ok: true,
            app_path: "/Applications/Peer Agent.app".to_owned(),
            display_name: "Peer Agent".to_owned(),
            is_packaged_app: true,
        },
        prompted_os_dialog: false,
    };
}

/// Switches the Wave 5 fixture updater state into active `DownloadingDelta` progress
/// (`12.6 MB / 18.4 MB`, `68.5%`, `6.4 MB/s`) for capturing the sidebar download progress
/// ring alongside the expanded Tray Popover.
pub fn apply_wave5_downloading_fixture(snapshot: &mut RuntimeSnapshot) {
    apply_wave5_verification_fixture(snapshot);
    snapshot.updater_state.phase = crate::updater::UpdaterPhase::DownloadingDelta;
    snapshot.updater_state.downloaded_bytes = 13_212_057;
    snapshot.updater_state.total_bytes = 19_293_798;
    snapshot.updater_state.bytes_per_sec = 6_710_886;
    snapshot.updater_state.percent_x10 = 685;
    snapshot.updater_state.staged_archive_path = None;
}
