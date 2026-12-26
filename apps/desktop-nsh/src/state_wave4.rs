//! Wave 4 modular state reducers, Core RPC dispatchers, and rich verification fixtures
//! for the 10-section Settings Center, Bot Drawer + Cat Workshop, Usage Modal,
//! `Cmd+K` Global Search, Onboarding, Automations Center, and Skills/MCP Workbench.

#![forbid(unsafe_code)]

mod directories;
mod install;
#[cfg(any(test, target_os = "macos"))]
pub(crate) mod onboarding;
mod pairing;
mod surfaces;
use crate::{
    rpc::{
        AppearanceDiffStyle, AutomationCenterState, AutomationProposalItem, AutomationRoutineItem,
        AutomationRunRecord, BotAvatarModel, BotMemoryCandidate, BotMemoryEntry, BotMemoryState,
        CapabilityWorkbenchState, DailyActivityPoint, FullSettingsState, InstalledSkillItem,
        LlmChannelModelEntry, LlmProviderRecord, MarketplaceSkillItem, McpProjectedTool,
        McpServerRecord, ModelRoutingRoleEntry, ModelRoutingState, OAuthSessionPhase,
        PeerRpcClient, QuotaChannelCard, QuotaHealth, QuotaWindowItem, RemoteAccessState,
        RemotePairedDevice, RemotePairingSession, RuntimeBinding, RuntimeDirectoryEntry,
        RuntimeDirectoryState, SecurityCenterState, SettingsAppearanceMode, UnifiedUsageState,
        UpdateCenterState, UpdateChannelPreference, UsageAttributionRow, UsageHeatmapCell,
        VaultApprovalRuleItem, VaultTemplateRecord, apply_channel_budget_response,
        apply_settings_json, build_redacted_diagnostics_json, decode_installed_skills,
        decode_mcp_servers, decode_model_routing, decode_providers_list,
        decode_remote_access_state, decode_routines_list, decode_runtime_catalog_with_llm,
        decode_runtime_directory, decode_sandbox_status, decode_security_center_extras,
        default_shortcut_bindings, sort_quota_channels,
    },
    state::{AppCommand, RuntimeBridge, RuntimeSnapshot, apply_wave3_verification_fixture},
};
pub use install::{InstallLog, Installation};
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

/// Strips paths, URLs, bearer/API tokens and long raw values from RPC/serde errors
/// so Settings error banners stay diagnostic without leaking secrets (r45 Screenshot #1).
pub(crate) fn redact_settings_error_detail(raw: &str) -> String {
    let mut cleaned = raw.trim().replace('\n', " ");
    for secret_prefix in ["sk-", "Bearer ", "eyJ", "http://", "https://", "file://"] {
        while let Some(pos) = cleaned.find(secret_prefix) {
            let end = cleaned[pos..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']'))
                .map(|off| pos + off)
                .unwrap_or(cleaned.len());
            cleaned.replace_range(pos..end, "[redacted]");
        }
    }
    // Strip Unix absolute paths (`/Users/...` etc.)
    let mut out = String::with_capacity(cleaned.len());
    let mut chars = cleaned.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '/'
            && chars
                .peek()
                .is_some_and(|n| n.is_ascii_alphanumeric() || *n == '.')
        {
            while let Some(&n) = chars.peek() {
                if n.is_whitespace() || matches!(n, '"' | '\'' | ',' | ')' | ':' | ';') {
                    break;
                }
                chars.next();
            }
            out.push_str("[path]");
        } else {
            out.push(ch);
        }
    }
    let s = out.trim();
    if s.chars().count() > 320 {
        let trunc: String = s.chars().take(319).collect();
        format!("{trunc}…")
    } else {
        s.to_owned()
    }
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
        .map(|rows| decode_providers_list(rows))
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

// Only carry observations across the same configuration. Newly disabled, replaced
// or removed instances must not inherit a previous account's model directory.
fn retain_observations(
    s: &RuntimeSnapshot,
    catalog: &mut crate::rpc::RuntimeCatalogState,
    dir: &mut RuntimeDirectoryState,
) {
    for row in dir.entries.iter_mut().filter(|e| !e.is_builtin) {
        // A sibling upsert advances the directory revision too. Compare this
        // instance's entire saved configuration (including account and args).
        let config = |v: &&peer_contract::wire::Instance| {
            v.instance_id.as_deref() == Some(row.instance_id.as_str())
        };
        if dir.configured.iter().find(config) != s.runtime_directory.configured.iter().find(config)
        {
            continue;
        }
        let Some(old) = s.runtime_directory.entries.iter().find(|e| {
            e.instance_id == row.instance_id
                && e.kind == row.kind
                && e.acp_product_id == row.acp_product_id
                && e.config_dir == row.config_dir
        }) else {
            continue;
        };
        // Phase 2 can resolve a bare command to an absolute installationPath.
        // Identity comes from the configuration above, not that resolved path.
        row.binary_path.clone_from(&old.binary_path);
        row.resolved_path.clone_from(&old.resolved_path);
        row.effective_config.clone_from(&old.effective_config);
        row.catalog_unverified = old.catalog_unverified;
        row.admitted = old.admitted;
        row.models.clone_from(&old.models);
        row.efforts.clone_from(&old.efforts);
        row.version_label.clone_from(&old.version_label);
        row.probe_state.clone_from(&old.probe_state);
        row.status_label.clone_from(&old.status_label);
        row.diagnostic.clone_from(&old.diagnostic);
        row.account_status.clone_from(&old.account_status);
        row.status_diagnostic.clone_from(&old.status_diagnostic);
        row.companion_version.clone_from(&old.companion_version);
        if dir.revision == s.runtime_directory.revision {
            row.command_preview.clone_from(&old.command_preview);
        }
        row.cli_missing = old.cli_missing;
        if let Some(engine) = catalog
            .roster_instances
            .iter_mut()
            .flatten()
            .find(|e| e.id == row.instance_id)
            && let Some(prev) = s.runtime_catalog.roster_engine(&row.instance_id)
        {
            engine.models.clone_from(&prev.models);
            engine.supported_efforts.clone_from(&prev.supported_efforts);
            engine.admitted = prev.admitted;
            engine.diagnostic.clone_from(&prev.diagnostic);
        }
        if let Some(engine) = catalog.engines.iter_mut().find(|e| e.id == row.instance_id)
            && let Some(prev) = s.runtime_catalog.engines.iter().find(|e| {
                e.id == engine.id
                    && e.kind == engine.kind
                    && e.acp_product_id == engine.acp_product_id
            })
        {
            engine.models.clone_from(&prev.models);
            engine.supported_efforts.clone_from(&prev.supported_efforts);
            engine.admitted = prev.admitted;
            engine.diagnostic.clone_from(&prev.diagnostic);
        }
    }
}

fn merge_probe(
    s: &mut RuntimeSnapshot,
    dir: RuntimeDirectoryState,
    catalog: crate::rpc::RuntimeCatalogState,
    id: &str,
) {
    if s.runtime_directory.revision != dir.revision
        || s.runtime_directory.configured != dir.configured
    {
        return;
    }
    if let Some(next) = dir.entries.into_iter().find(|e| e.instance_id == id)
        && let Some(row) = s
            .runtime_directory
            .entries
            .iter_mut()
            .find(|e| e.instance_id == id)
    {
        *row = next;
        if (row.admitted || row.probe_state == "auth_required")
            && s.install_log.probe_target.as_deref() == Some(id)
            && matches!(&s.installation,Some(Installation::Failed(_,reason)) if reason=="probe")
        {
            s.installation = None;
        }
    }
    if let Some(row) = s
        .runtime_catalog
        .roster_instances
        .iter_mut()
        .flatten()
        .find(|e| e.id == id)
        && let Some(next) = catalog.roster_engine(id)
    {
        row.clone_from(next);
    }
    if let Some(next) = catalog.engines.into_iter().find(|e| e.id == id)
        && let Some(row) = s.runtime_catalog.engines.iter_mut().find(|e| e.id == id)
    {
        *row = next;
    }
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
    Box::pin(hydrate_domains(rpc, bridge, None)).await;
}
fn login_dispatched(s: &mut RuntimeSnapshot, id: &str, revision: u64) {
    let dir = &mut s.runtime_directory;
    if dir.revision != revision {
        return;
    }
    dir.revision = revision.saturating_add(1);
    if let Some(row) = dir.entries.iter_mut().find(|r| r.instance_id == id) {
        row.admitted = false;
        row.models.clear();
        row.efforts.clear();
        row.diagnostic = None;
        row.status_diagnostic = None;
        row.account_status = "unknown".into();
        row.status_label = "待复查".into();
        row.probe_state = "awaiting_login".into();
    }
    for engine in s
        .runtime_catalog
        .engines
        .iter_mut()
        .chain(s.runtime_catalog.roster_instances.iter_mut().flatten())
        .filter(|r| r.id == id)
    {
        engine.admitted = false;
        engine.models.clear();
        engine.supported_efforts.clear();
    }
}
async fn hydrate_instance(rpc: &PeerRpcClient, bridge: &RuntimeBridge, id: &str) {
    bridge.update_snapshot(|s| s.probing_instance = Some(id.into()));
    Box::pin(hydrate_domains(rpc, bridge, Some(id))).await;
    bridge.update_snapshot(|s| {
        if s.probing_instance.as_deref() == Some(id) {
            s.probing_instance = None
        }
    });
}
async fn hydrate_domains(rpc: &PeerRpcClient, bridge: &RuntimeBridge, target: Option<&str>) {
    bridge.attach_reader(rpc);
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

    let mut domain_errors = std::collections::BTreeMap::<String, String>::new();
    let mut record_err = |domain: &str,
                          rpc_name: &str,
                          label_zh: &str,
                          err: &peer_core_rpc::LocalCoreError| {
        let detail = err.to_string();
        tracing::warn!(domain, rpc = rpc_name, error = %detail, "settings domain hydration failed");
        let redacted = redact_settings_error_detail(&detail);
        let msg = if redacted.is_empty() {
            format!("{label_zh}未能加载，可重试")
        } else {
            format!("{label_zh}未能加载（{redacted}）")
        };
        domain_errors.insert(domain.to_owned(), msg);
    };
    if let (Err(eg), Err(el)) = (&providers_groups_res, &providers_list_res) {
        record_err("providers", "classic.llm.providers", "模型提供商", eg);
        tracing::warn!(domain = "providers", rpc = "classic.llm.providers.list", error = %el, "provider fallback failed");
    }
    if let Err(e) = &llm_catalog_res {
        record_err("catalog", "classic.llm.catalog", "模型目录", e);
    }
    if let Err(e) = &settings_raw_res {
        record_err("settings", "settings.get", "通用偏好设置", e);
    }
    if let Err(e) = &global_rules_res {
        record_err("global_rules", "vault.global_rules.get", "全局规则", e);
    }
    if let Err(e) = &routing_res {
        record_err("routing", "model_routing.get", "模型路由配置", e);
    }
    if let Err(e) = &sandbox_res {
        record_err("sandbox", "sandbox.status", "安全沙箱状态", e);
    }
    if let Err(e) = &sandbox_hooks_res {
        record_err("sandbox_hooks", "sandbox.hooks.list", "沙箱钩子规则", e);
    }
    if let Err(e) = &vault_rules_res {
        record_err("vault_rules", "vault.rules.list", "授权规则列表", e);
    }
    if let Err(e) = &computer_use_res {
        let text = e.to_string();
        // Capability unavailability in non-desktop/unbound hosts is not corrupt settings.
        if !text.contains("Local Desktop host required") && !text.contains("-32005") {
            record_err("computer_use", "computerUse.policy.get", "桌面控制策略", e);
        } else {
            tracing::debug!(domain = "computer_use", error = %text, "computerUse unavailable in current host");
        }
    }
    let core_settings_failed = settings_raw_res.is_err();
    let raw_providers = providers_groups_res
        .ok()
        .or_else(|| providers_list_res.ok());
    let llm_catalog_val = llm_catalog_res.ok();
    let rt_instances_val = rt_instances_res.ok();
    let rt_manifests_val = rt_manifests_res.ok();
    let rt_pool_val = rt_pool_res.ok();

    let mut parsed_providers = raw_providers
        .as_ref()
        .map(|rows| decode_providers_list(rows))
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
    let mut initial_catalog = decode_runtime_catalog_with_llm(
        None,
        rt_instances_val.as_ref(),
        rt_manifests_val.as_ref(),
        &[],
        llm_catalog_val.as_deref(),
        raw_providers.as_deref(),
    );

    let proposals = rpc.proposal_metadata().await;
    let mut skip_probe = false;
    bridge.update_snapshot(|s| {
        // Auto-clear stale global settings warning banner once core settings load or
        // when isolating optional sub-domain failures to their own Settings section (r45 Chain G).
        if matches!(
            s.command_error.as_deref(),
            Some("部分设置未能加载，请重新打开设置重试")
        ) {
            s.command_error = None;
        }
        s.settings_domain_errors = domain_errors;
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
        let previous_failure = s.runtime_directory.load_failed;
        s.runtime_directory.load_failed = true;
        if rt_instances_val.is_some() {
            let mut dir = decode_runtime_directory(
                rt_instances_val.as_ref(),
                rt_manifests_val.as_ref(),
                None,
                rt_pool_val.as_ref(),
            );
            if dir.revision < s.runtime_directory.revision {
                return;
            }
            retain_observations(s, &mut initial_catalog, &mut dir);
            skip_probe = target.is_none()
                && !previous_failure
                && rt_manifests_val.is_some()
                && rt_pool_val.is_some()
                && !dir.entries.iter().any(|r| {
                    !r.is_builtin
                        && matches!(r.probe_state.as_str(), "unprobed" | "probing" | "error")
                })
                && s.runtime_directory.configured == dir.configured
                && bridge
                    .last_probe
                    .lock()
                    .is_ok_and(|last| recent_probe(*last, s.generation, dir.revision));
            for row in &mut dir.entries {
                if row.probe_state == "unprobed" && target.is_none_or(|id| row.instance_id == id) {
                    row.probe_state = "probing".into();
                    row.status_label = "正在检测".into();
                }
            }
            if llm_catalog_val.is_none()
                && let Some(peer) = initial_catalog
                    .engines
                    .iter_mut()
                    .find(|e| e.kind == "peer")
                && let Some(prev) = s.runtime_catalog.engines.iter().find(|e| e.kind == "peer")
            {
                peer.clone_from(prev)
            }
            if !initial_catalog.engines.is_empty() {
                s.runtime_catalog = initial_catalog;
            }
            if dir.entries.iter().any(|e| e.is_builtin) {
                apply_directory(s, dir, rt_pool_val.is_none() || rt_manifests_val.is_none());
            }
        }
        if let Ok(val) = routing_res {
            s.model_routing = decode_model_routing(&val, &s.model_routing);
        }
        crate::rpc::usage::reconcile_budget_cards(&mut s.usage_state, &s.providers);
        if let Ok(sandbox) = &sandbox_res {
            decode_sandbox_status(sandbox, &mut s.security_state);
        }
        decode_security_center_extras(
            &mut s.security_state,
            vault_rules_res.ok().as_ref(),
            sandbox_hooks_res.ok().as_ref(),
            computer_use_res.ok().as_ref(),
        );
        if let Some(raw) = preferences
            && let Some(key) = raw.emergency_stop_hotkey.as_deref()
        {
            s.security_state.emergency_stop_hotkey = key.into();
        }
        match (&remote_st, &remote_dev) {
            (Ok(status), Ok(devices)) => {
                let previous = s.remote_access.active_pairing.take();
                let expires = s.remote_access.expires;
                s.remote_access = decode_remote_access_state(Some(status), Some(devices));
                if s.remote_access.enabled
                    && let Some(mut session) = previous
                {
                    s.remote_access.expires = expires;
                    let target = status
                        .pending_confirmations
                        .as_deref()
                        .and_then(|rows| rows.iter().find(|r| r.pairing_id == session.pairing_id));
                    s.remote_access.confirmation = target.map(|r| r.confirmation_id.clone());
                    session.fingerprint_6digit =
                        target.map(|r| r.fingerprint.clone()).unwrap_or_default();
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
            if let Some(gp) = val.globally_paused {
                s.automations.scheduler_paused = gp;
            }
            s.automations.routines = decode_routines_list(&val);
        }
        if let Ok(st) = routines_state_res
            && let Some(paused) = st.globally_paused
        {
            s.automations.scheduler_paused = paused;
        }
        if let Ok(val) = skills_res {
            s.capabilities.installed_skills = decode_installed_skills(&val);
        }
        if let Ok(inst_val) = mcp_inst {
            s.capabilities.mcp_servers = decode_mcp_servers(&inst_val, mcp_caps.ok().as_deref());
        }
    });

    if skip_probe {
        return;
    }
    // Subscribe before dispatch. The final snapshot repairs any dropped progress events.
    let publish = |batch: &peer_contract::runtime_manifest::RuntimeInstancesProbeResult| {
        if !crate::rpc::runtime::probe_current(rt_instances_val.as_ref(), Some(batch.revision)) {
            return false;
        }
        let Ok(batch_json) = serde_json::to_value(batch) else {
            return false;
        };
        let typed_probes: Vec<peer_contract::responses::ProbeResult> = batch_json["probes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                serde_json::from_value::<
                        peer_contract::runtime_manifest::RuntimeInstanceProbeResult,
                    >(p.clone())
                    .ok()
                    .map(peer_contract::responses::ProbeResult::from)
            })
            .collect();
        let catalog = decode_runtime_catalog_with_llm(
            None,
            rt_instances_val.as_ref(),
            rt_manifests_val.as_ref(),
            &typed_probes,
            llm_catalog_val.as_deref(),
            raw_providers.as_deref(),
        );
        let dir = decode_runtime_directory(
            rt_instances_val.as_ref(),
            rt_manifests_val.as_ref(),
            Some(&typed_probes),
            rt_pool_val.as_ref(),
        );
        bridge.update_snapshot(|s| {
            for v in &typed_probes {
                let id = v.instance_id.as_str();
                if target.is_some_and(|t| t != id)
                    || !dir.entries.iter().any(|e| {
                        e.instance_id == id && !e.is_builtin && e.probe_state != "unprobed"
                    })
                {
                    continue;
                }
                merge_probe(s, dir.clone(), catalog.clone(), id);
            }
        });
        true
    };
    let mut events = rpc.subscribe_events();
    let request = async {
        match target {
            Some(id) => rpc.probe_instance(id).await,
            None => rpc.runtime_instances_probe_all().await,
        }
    };
    tokio::pin!(request);
    let probes = loop {
        tokio::select! {
            result=&mut request=>break result,
            msg=events.recv(),if target.is_none()=>match msg{
                Ok(peer_core_rpc::LocalCoreEvent::Notification{method,params}) if method=="runtime.instances.probed"=>{
                    if let Ok(batch) = peer_contract::decode_notification::<peer_contract::registry::RuntimeInstancesProbed>(&method, params) {
                        publish(&batch);
                    }
                },
                Err(tokio::sync::broadcast::error::RecvError::Closed)=>break request.await,
                _=>{}
            }
        }
    };
    if !probes.as_ref().is_ok_and(publish) {
        bridge.update_snapshot(|s| {
            if rt_instances_val
                .as_ref()
                .is_some_and(|v| v.revision == Some(s.runtime_directory.revision))
            {
                s.runtime_directory.load_failed = true;
                for row in &mut s.runtime_directory.entries {
                    if row.probe_state == "probing" && target.is_none_or(|id| row.instance_id == id)
                    {
                        row.probe_state = "unprobed".into();
                        row.status_label = "待检测".into();
                    }
                }
            }
        });
    } else {
        let snap = bridge.snapshot();
        let dir = snap.runtime_directory;
        if target.is_none()
            && !dir.load_failed
            && !dir.entries.iter().any(|r| {
                !r.is_builtin && matches!(r.probe_state.as_str(), "probing" | "unprobed" | "error")
            })
            && rt_instances_val
                .as_ref()
                .is_some_and(|v| v.revision == Some(dir.revision))
            && let Ok(mut last) = bridge.last_probe.lock()
        {
            *last = Some((snap.generation, dir.revision, std::time::Instant::now()));
        }
        for row in dir.entries.iter().filter(|r| {
            !r.admitted
                && !r.is_builtin
                && !r.cli_missing
                && target.is_none_or(|id| r.instance_id == id)
                // A failed probe does not establish a login requirement.
                && r.probe_state == "auth_required"
                && dir.configured.iter().any(|v| {
                    v.instance_id.as_deref() == Some(r.instance_id.as_str())
                        && v.enabled == Some(true)
                        && v.auth_mode.as_deref() == Some("byos")
                })
                && !r
                    .diagnostic
                    .as_deref()
                    .unwrap_or_default()
                    .contains("companion")
        }) {
            let manifest = row.acp_product_id.as_deref().unwrap_or(&row.kind);
            if let Some(command) = crate::platform::login::Login::preview(
                rpc,
                &row.instance_id,
                manifest,
                dir.revision,
            )
            .await
            {
                bridge.update_snapshot(|s| {
                    if s.runtime_directory.revision == dir.revision
                        && let Some(dest) =
                            s.runtime_directory.entries.iter_mut().find(|v| *v == row)
                    {
                        dest.command_preview = Some(command);
                    }
                });
            }
        }
    }
    if let Ok(mut loaded) = bridge.settings_loaded.lock() {
        // Optional sub-domain errors must not leave `settings_loaded` permanently `None`
        // and cause an infinite re-hydration banner loop on every Settings open.
        *loaded = (!core_settings_failed).then(std::time::Instant::now);
    }
}

/// Core shallow-merges the top level. Preserve unknown nested fields and submit only changed keys.
async fn save_preferences(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    next: &FullSettingsState,
) -> Result<(), String> {
    let snapshot = bridge.snapshot();
    let zh = snapshot.locale.starts_with("zh");
    let invalid = || {
        if zh {
            "无法确认设置，请检查偏好值或版本".to_string()
        } else {
            "Invalid preferences or stale version".to_string()
        }
    };
    let explain = |e| crate::state::delivery::error(&e, zh);
    let prior = &snapshot.settings_state;
    let mut patch = json!({});
    if prior.locale != next.locale {
        patch["locale"] = json!(next.locale);
    }
    if prior.appearance_mode != next.appearance_mode
        || prior.diff_style != next.diff_style
        || prior.chat_ambient_style != next.chat_ambient_style
        || prior.chat_ambient_flow != next.chat_ambient_flow
        || prior.glass_opacity != next.glass_opacity
        || prior.body_font_size != next.body_font_size
        || prior.code_font_size != next.code_font_size
    {
        let mut appearance = rpc
            .appearance_patch(next.appearance_mode, Some(next.glass_opacity))
            .await
            .map_err(explain)?;
        appearance["chatAmbientStyle"] = json!(crate::ui::ambient::STYLES[next.chat_ambient_style]);
        appearance["chatAmbientFlow"] = json!(next.chat_ambient_flow);
        appearance["diffStyle"] = json!(next.diff_style.as_api_str());
        appearance["bodyFontSize"] = json!(next.body_font_size.clamp(12, 20));
        appearance["codeFontSize"] = json!(next.code_font_size.clamp(11, 18));
        patch["appearance"] = appearance;
    }
    if prior.reply_language != next.reply_language {
        patch["replyLanguage"] = json!(next.reply_language);
    }
    if prior.system_instructions != next.system_instructions {
        patch["systemInstructions"] = json!(next.system_instructions);
    }
    if prior.sync_runtime_quotas != next.sync_runtime_quotas {
        patch["syncRuntimeQuotas"] = json!(next.sync_runtime_quotas);
    }
    if prior.git_branch_prefix != next.git_branch_prefix
        || prior.default_worktree_base != next.default_worktree_base
        || prior.shortcuts != next.shortcuts
    {
        let current = serde_json::to_value(rpc.get_settings_raw().await.map_err(explain)?)
            .unwrap_or(Value::Null);
        if prior.git_branch_prefix != next.git_branch_prefix
            || prior.default_worktree_base != next.default_worktree_base
        {
            patch["git"] = current["git"].clone();
            if !patch["git"].is_null() && !patch["git"].is_object() {
                return Err(invalid());
            }
            patch["git"]["branchPrefix"] = json!(next.git_branch_prefix);
            patch["git"]["defaultWorktreeBase"] = json!(next.default_worktree_base);
        }
        if prior.shortcuts != next.shortcuts {
            let mut keys = current["shortcuts"].clone();
            if !keys.is_null() && !keys.is_object() {
                return Err(invalid());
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
                    .map_err(|_| invalid())?;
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
        let raw = rpc
            .update_settings_patch(patch.clone())
            .await
            .map_err(explain)?;
        let raw_json = serde_json::to_value(&raw).unwrap_or(Value::Null);
        fn subset(actual: &Value, expected: &Value) -> bool {
            match (actual, expected) {
                (Value::Object(a), Value::Object(e)) => e
                    .iter()
                    .all(|(k, v)| a.get(k).is_some_and(|av| subset(av, v))),
                _ => actual == expected,
            }
        }
        if !subset(&raw_json, &patch) {
            return Err(crate::state::delivery::rejection(&raw_json, zh));
        }
        bridge.update_snapshot(|s| {
            apply_settings_json(&mut s.settings_state, Some(&raw), None);
            s.locale = s.settings_state.locale.clone();
            if let Some(key) = raw.emergency_stop_hotkey.as_deref() {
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
            .ok_or_else(invalid)?
            .workspace_id;
        let record = rpc.project_memory_list(ws).await.map_err(explain)?;
        let revision = record
            .policy
            .as_ref()
            .and_then(|p| p.settings_revision.as_deref())
            .ok_or_else(invalid)?;
        let receipt = rpc
            .call::<peer_contract::registry::ProjectMemorySetSwitches>(
                &peer_contract::params::ProjectMemorySetSwitchesParams {
                    workspace_id: Some(ws.to_owned()),
                    global_enabled: None,
                    project_enabled: None,
                    patch: Some(peer_contract::params::MemorySwitchesPatch {
                        global_enabled: None,
                        project_enabled: None,
                        auto_curate: (prior.memory_auto_organize != next.memory_auto_organize)
                            .then_some(next.memory_auto_organize),
                        learn_preferences: (prior.memory_preference_learning
                            != next.memory_preference_learning)
                            .then_some(next.memory_preference_learning),
                    }),
                    expected: Some(peer_contract::params::MemoryExpectedRevisions {
                        settings_revision: Some(revision.to_owned()),
                        profile_revision: None,
                    }),
                },
            )
            .await
            .map_err(explain)?;
        if !receipt.ok {
            return Err(crate::state::delivery::rejection(
                &serde_json::to_value(&receipt).unwrap_or_default(),
                zh,
            ));
        }
        let raw = rpc.get_settings_raw().await.map_err(explain)?;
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
        Ok(v) => s.capabilities.mcp_servers = decode_mcp_servers(&v, caps.ok().as_deref()),
        Err(_) => s.command_error = Some("无法刷新服务 / Could not refresh servers".into()),
    });
}
pub(crate) use surfaces::refresh_automations;
/// Dispatches Wave 4 commands to the real in-process `PeerRpcClient` (called from the
/// background Tokio worker loop in `state.rs`).
pub async fn handle_wave4_worker_command(
    rpc: &PeerRpcClient,
    bridge: &Arc<RuntimeBridge>,
    cmd: AppCommand,
) {
    // Keep the large domain fan-out future off the worker's caller stack.
    Box::pin(dispatch_domain(rpc, bridge, cmd)).await;
}
async fn dispatch_domain(rpc: &PeerRpcClient, bridge: &Arc<RuntimeBridge>, cmd: AppCommand) {
    if surfaces::handle(rpc, bridge, &cmd).await {
        return;
    }
    if let AppCommand::RefreshUsage { force } = &cmd {
        super::state::usage_refresh::start(rpc.clone(), bridge.clone(), *force);
        return;
    }
    if matches!(cmd, AppCommand::RefreshSettings) {
        hydrate_wave4_domains_rpc(rpc, bridge).await;
        return;
    }
    if let AppCommand::DismissSettingsDomainError(domain) = cmd {
        bridge.update_snapshot(|s| {
            s.settings_domain_errors.remove(&domain);
        });
        return;
    }
    if matches!(cmd, AppCommand::DismissCommandError) {
        bridge.update_snapshot(|s| s.command_error = None);
        return;
    }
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
    let fail =
        |msg: &str| {
            bridge.update_snapshot(|s| {
                let localized = msg.split_once(" / ").map_or(msg, |(cn, en)| {
                    if s.locale.starts_with("zh") { cn } else { en }
                });
                s.command_error = Some(localized.into());
            })
        };
    let _confirmed = |v: &Value| v["ok"] != false && v["success"] != false;

    let refresh = matches!(
        &cmd,
        AppCommand::SetDefaultRuntimeInstance(_)
            | AppCommand::DeleteRuntime { .. }
            | AppCommand::ReleaseIdleRuntimePool
            | AppCommand::RevokeVaultRule(_)
            | AppCommand::SetRemoteAccessConfig { .. }
            | AppCommand::RevokeRemoteDevice(_)
            | AppCommand::EnableRemoteAndCreatePairing
            | AppCommand::CompleteOnboarding
            | AppCommand::ProbeLocalOllama
            | AppCommand::QuickAddProviderAndVerify(_)
            | AppCommand::DiscoverLocalProjects
            | AppCommand::BatchCreateProjectBots(_)
            | AppCommand::SetSyncRuntimeQuotas(_)
    );
    let saving = refresh
        || matches!(
            &cmd,
            AppCommand::SaveFullSettings(_)
                | AppCommand::SavePreferencesAt { .. }
                | AppCommand::UpdateBotProfile { .. }
                | AppCommand::SetLocale { .. }
                | AppCommand::ToggleAutomationPaused { .. }
                | AppCommand::ToggleMcpServerEnabled { .. }
                | AppCommand::RegisterMcpServer(_)
                | AppCommand::ToggleSkillEnabled { .. }
                | AppCommand::InstallMarketSkill { .. }
                | AppCommand::CreateAutomation(_)
                | AppCommand::SaveProvider(_)
                | AppCommand::SaveChannelBudget { .. }
                | AppCommand::SetBotMemorySwitches { .. }
                | AppCommand::SetEmergencyStopHotkey(_)
                | AppCommand::SetComputerUseEnabled(_)
                | AppCommand::SetDefaultProviderModel { .. }
        );
    match cmd {
        AppCommand::SavePins(keys) => {
            crate::state::layout::persist(rpc, bridge, "desktopRosterPins", json!(keys)).await;
        }
        AppCommand::SaveColumns(widths) => {
            crate::state::layout::persist(rpc, bridge, "desktopColumnWidths", json!(widths)).await;
        }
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
                .is_ok_and(|raw| raw.emergency_stop_hotkey.as_deref() == Some(key.as_str()))
            {
                bridge.update_snapshot(|s| s.security_state.emergency_stop_hotkey = key.clone());
            } else {
                fail("快捷键未保存 / Shortcut was not saved")
            }
        }
        AppCommand::RegisterMcpServer(record) => {
            if record.transport != "streamable_http"
                || !rpc
                    .register_server(&record)
                    .await
                    .as_ref()
                    .is_ok_and(|v| v.ok && v.success != Some(false))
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
            crate::state::delivery::check(bridge, rpc.act_on_proposal(&proposal, approve).await);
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
                .is_ok_and(|v| v.ok);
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
        AppCommand::SavePreferencesAt { seq, next } => {
            if seq >= bridge.snapshot().appearance_seq {
                match save_preferences(rpc, bridge, &next).await {
                    Ok(()) => {
                        bridge.update_snapshot(|s| s.appearance_seq = s.appearance_seq.max(seq))
                    }
                    Err(reason) => fail(&reason),
                }
            }
        }
        AppCommand::SaveFullSettings(next) => {
            if let Err(reason) = save_preferences(rpc, bridge, &next).await {
                fail(&reason);
            }
        }
        AppCommand::SetLocale { revision, locale } => {
            let ok = rpc
                .update_settings_patch(json!({"locale":locale}))
                .await
                .is_ok_and(|v| v.locale.as_deref() == Some(locale.as_str()));
            bridge.locale_saved(revision, locale, ok);
        }
        AppCommand::LoginRuntime {
            id,
            manifest,
            revision,
            copy,
        } => {
            let ok = bridge
                .login
                .run(rpc, bridge, &id, &manifest, revision, copy)
                .await;
            if ok && !copy {
                bridge.update_snapshot(|s| login_dispatched(s, &id, revision));
            } else if !ok && !copy {
                // A failed terminal receipt can follow a successful revision change.
                hydrate_instance(rpc, bridge, &id).await;
            }
            if !ok {
                bridge.update_snapshot(|s| {
                    s.command_error = Some(
                        if s.locale.starts_with("zh") {
                            "登录操作未完成，请查看当前引擎的配置提示或重新检测"
                        } else {
                            "Login action unavailable. Check the instance path and settings."
                        }
                        .into(),
                    )
                });
            }
        }
        AppCommand::ProbeInstance(id) => {
            bridge.login.reviewed(&id);
            hydrate_instance(rpc, bridge, &id).await
        }
        AppCommand::SetDefaultRuntimeInstance(instance_id) => {
            let rev = bridge.snapshot().runtime_directory.revision;
            crate::state::delivery::check(
                bridge,
                rpc.runtime_set_default(&instance_id, Some(rev)).await,
            );
        }
        AppCommand::InstallManagedRuntime {
            manifest_id,
            instance_id,
            revision,
        } => {
            let (rpc, bridge) = (rpc.clone(), bridge.clone());
            tokio::spawn(async move {
                install::run(&rpc, &bridge, manifest_id, instance_id, revision).await;
            });
        }
        AppCommand::SaveRuntime {
            revision,
            mut instance,
        } => {
            if instance.get("instanceId").is_none() {
                instance["instanceId"] = json!(next_operation_id("engine"));
            }
            let id = instance["instanceId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let Ok(settings) = serde_json::from_value::<
                peer_contract::runtime_manifest::RuntimeInstanceSettings,
            >(instance) else {
                fail("引擎未保存，请检查路径和配置后重试");
                return;
            };
            if !rpc
                .runtime_upsert(revision, settings)
                .await
                .is_ok_and(|receipt| receipt.instance.settings.instance_id == id)
            {
                fail("引擎未保存，请检查路径和配置后重试")
            } else {
                hydrate_instance(rpc, bridge, &id).await;
            }
        }
        AppCommand::DeleteRuntime { revision, id } => {
            if !rpc.runtime_delete(revision, &id).await.is_ok() {
                fail("引擎未删除，请刷新后重试")
            }
        }
        AppCommand::ReleaseIdleRuntimePool => {
            crate::state::delivery::check(bridge, rpc.runtime_pool_release_all().await);
        }
        AppCommand::SaveProvider(provider) => {
            let is_new_draft = provider.id.starts_with("prov-custom-");
            if is_new_draft {
                let mut payload = serde_json::Map::new();
                payload.insert("name".to_owned(), json!(provider.name));
                payload.insert("channelId".to_owned(), json!(provider.channel_id));
                payload.insert("provider".to_owned(), json!("openai"));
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
                let result = rpc.llm_provider_add(Value::Object(payload)).await;
                if let Ok(saved) = &result {
                    let group = saved.group_id.as_deref().unwrap_or(saved.id.as_str());
                    refresh_providers_and_catalog(rpc, bridge).await;
                    bridge.update_snapshot(|s| {
                        s.model_feedback
                            .insert(provider.id, json!({"savedGroup":group}));
                    });
                    return;
                }
                crate::state::delivery::check(bridge, result);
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
                crate::state::delivery::check(
                    bridge,
                    rpc.llm_provider_update(json!({
                        "id": provider.id,
                        "patch": Value::Object(patch),
                    }))
                    .await,
                );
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
                .is_ok()
            {
                fail("未能删除服务商 / Provider removal unconfirmed")
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::TestProvider(id) => {
            let start = std::time::Instant::now();
            bridge.update_snapshot(|s| {
                s.model_feedback.insert(id.clone(), json!({"busy":true}));
            });
            let result = rpc.llm_provider_test(&id).await;
            let ok = result.as_ref().is_ok_and(|v| v.success);
            bridge.update_snapshot(|s| {
                s.model_feedback
                    .insert(id, json!({"ok":ok,"ms":start.elapsed().as_millis()}));
            });
        }
        AppCommand::FetchProviderModels {
            provider_id,
            group_id,
        } => {
            bridge.update_snapshot(|s| {
                s.model_feedback
                    .insert(group_id.clone(), json!({"busy":true}));
            });
            let result = rpc.llm_models_list(&provider_id, true).await;
            let models = result.ok().filter(|v| v.success).and_then(|v| v.models);
            bridge.update_snapshot(|s| {
                s.model_feedback
                    .insert(group_id, json!({"ok":models.is_some(),"models":models}));
            });
        }
        AppCommand::AddProviderModel {
            group_id,
            model,
            label,
        } => {
            let mut patch = json!({"model":model.trim()});
            if let Some(lbl) = label {
                patch["modelLabel"] = json!(lbl);
            }
            let result = rpc.llm_provider_add_model(&group_id, patch).await;
            if !result.as_ref().is_ok_and(|a| {
                a.iter().any(|m| {
                    m.group_id.as_deref() == Some(group_id.as_str())
                        && m.model.as_deref() == Some(model.trim())
                })
            }) {
                fail(
                    "添加未确认，请检查模型标识和渠道配置 / Could not confirm addition. Check the model ID and channel.",
                )
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::RemoveProviderModel { provider_id, .. } => {
            let result = rpc.llm_provider_remove(&provider_id).await;
            if !result
                .as_ref()
                .is_ok_and(|a| a.iter().all(|m| m.id != provider_id))
            {
                fail(
                    "移除未确认，请检查渠道配置后重试 / Removal unconfirmed. Check the channel and try again.",
                )
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::SetDefaultProviderModel { provider_id, .. } => {
            let result = rpc.llm_provider_set_default(&provider_id).await;
            if !result.as_ref().is_ok_and(|a| {
                a.iter()
                    .any(|m| m.id == provider_id && m.is_default == Some(true))
            }) {
                fail("默认模型未保存，请检查渠道连接 / Default model not saved. Check the channel.")
            }
            refresh_providers_and_catalog(rpc, bridge).await;
        }
        AppCommand::StartOAuthFlow {
            domain, target_id, ..
        } => {
            let result = if domain == "mcp" {
                rpc.mcp_oauth_start(&target_id).await
            } else if matches!(target_id.as_str(), "oauth_chatgpt" | "oauth_grok") {
                let channel = if target_id == "oauth_grok" {
                    "grok"
                } else {
                    "openai"
                };
                rpc.llm_oauth_start(json!({
                    "authMethod": target_id,
                    "channelId": channel,
                }))
                .await
            } else {
                rpc.llm_oauth_start(json!({"id":target_id})).await
            };
            if !result.as_ref().is_ok_and(|v| !v.session_id.is_empty()) {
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
            if result.as_ref().is_ok_and(|v| v.success) {
                bridge.update_snapshot(|s| s.oauth_session = None)
            } else {
                fail("取消未确认 / Cancellation unconfirmed")
            }
        }
        AppCommand::SaveChannelBudget {
            provider_id,
            monthly_limit,
            currency,
            ..
        } => {
            let Some((group_id, rev)) = bridge
                .snapshot()
                .providers
                .iter()
                .find(|p| p.id == provider_id || p.group_id == provider_id)
                .map(|p| (p.group_id.clone(), p.budget_revision.clone()))
            else {
                fail("未找到渠道，请刷新后重试 / Provider unavailable. Refresh first.");
                return;
            };
            let Some(limit_str) = usd_limit(&monthly_limit, &currency) else {
                fail(
                    "请输入大于零的美元金额，最多两位小数 / Enter a positive USD amount with at most two decimal places.",
                );
                return;
            };
            let Some(config) = rpc
                .usage_channel_budget(&group_id)
                .await
                .ok()
                .and_then(|prior| serde_json::to_value(prior).ok())
                .and_then(|prior| edit_budget(&prior, &rev, limit_str))
            else {
                fail(
                    "未能核对原预算，未保存。请刷新后重试 / Could not verify current budget. Refresh first.",
                );
                return;
            };
            match rpc.usage_save_channel_budget(&group_id, &rev, config).await {
                Ok(saved) if !saved.revision.is_empty() => {
                    let refreshed = rpc
                        .usage_channel_budget(&group_id)
                        .await
                        .ok()
                        .filter(|v| v.revision == saved.revision);
                    if refreshed.is_none() {
                        fail(
                            "预算已保存，暂时无法回读，请刷新核对 / Budget saved. Refresh to verify.",
                        );
                        return;
                    }
                    bridge.update_snapshot(|s| {
                        if let Some(p) = s
                            .providers
                            .iter_mut()
                            .find(|p| p.group_id == group_id || p.id == provider_id)
                        {
                            p.budget_revision = saved.revision.clone();
                            if let Some(ref val) = refreshed {
                                apply_channel_budget_response(p, val);
                            }
                        }
                    });
                }
                _ => fail(
                    "预算保存未确认，请刷新核对后重试 / Budget save unconfirmed. Refresh and verify before retrying.",
                ),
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
            // model_routing targets a provider entry. Conversation bindings
            // instead use the canonical provider::model key.
            let selected = binding.model.as_deref().unwrap_or_default();
            let entry = if binding.kind == "peer" {
                bridge
                    .snapshot()
                    .runtime_catalog
                    .engine_for_binding(Some(&binding))
                    .and_then(|e| e.models.iter().find(|m| m.matches_key(selected)))
                    .and_then(|m| m.entry_id.clone())
            } else {
                None
            };
            let model = entry.as_deref().unwrap_or(selected);
            let mut target = json!({"runtimeId":runtime_id,"modelId":model,"fastMode":binding.fast_mode.unwrap_or(false)});
            if let Some(effort) = binding.effort.as_deref() {
                target["reasoningEffort"] = json!(effort);
            }
            let patch = if slot_id == "primary" || slot_id == "fallback" {
                let Ok(current) = rpc.model_routing_get().await else {
                    fail("无法读取当前分工，请重试");
                    return;
                };
                let current_json = serde_json::to_value(&current).unwrap_or(Value::Null);
                let mut defaults = current_json
                    .pointer("/routing/newBotDefaults")
                    .cloned()
                    .unwrap_or_else(|| json!({"primaryTarget": current_json.pointer("/routing/tiers/fast/primaryTarget"), "fallbackTargets": []}));
                if slot_id == "primary" {
                    defaults["primaryTarget"] = target;
                } else {
                    let mut values = defaults["fallbackTargets"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    if values.is_empty() {
                        values.push(target)
                    } else {
                        values[0] = target
                    }
                    defaults["fallbackTargets"] = json!(values);
                }
                json!({"newBotDefaults":defaults})
            } else {
                json!({"roles":{(slot_id):{"mode":"fixed","target":target}}})
            };
            match rpc.model_routing_update(patch).await {
                Ok(val) => bridge.update_snapshot(|s| {
                    s.model_routing = decode_model_routing(&val, &s.model_routing)
                }),
                _ => fail("分工设置未保存，请重试 / Could not save routing. Try again."),
            }
        }
        AppCommand::SetComputerUseEnabled(enabled) => {
            let security = bridge.snapshot().security_state;
            let rev = security.computer_use_revision;
            let Some(mut policy_obj) = security.computer_use_policy else {
                fail("请先刷新安全设置 / Refresh security settings first");
                return;
            };
            policy_obj.enabled = enabled;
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
                .is_ok_and(|v| v.ok)
            {
                bridge.update_snapshot(|s| s.security_state.emergency_stop_triggered = true)
            } else {
                fail("急停未确认 / Emergency stop unconfirmed")
            }
        }
        AppCommand::RevokeVaultRule(rule_id) => {
            let selected = bridge
                .snapshot()
                .remembered_directories
                .into_iter()
                .find_map(|(ws, rows)| {
                    rows.into_iter()
                        .find(|r| r.rule_id == rule_id)
                        .map(|r| (ws, r.revision))
                });
            if let Some((ws, revision)) = selected {
                crate::state::delivery::check(
                    bridge,
                    rpc.vault_rule_revoke(&rule_id, revision, &next_operation_id("revoke-folder"))
                        .await,
                );
                directories::refresh(rpc, bridge, &ws).await;
                return;
            }
            let rev = bridge
                .snapshot()
                .security_state
                .approval_rules
                .iter()
                .find(|r| r.rule_id == rule_id)
                .map(|r| r.revision)
                .unwrap_or(0);
            let op_id = next_operation_id("revoke-rule");
            crate::state::delivery::check(
                bridge,
                rpc.vault_rule_revoke(&rule_id, rev, &op_id).await,
            );
        }
        AppCommand::SetRemoteAccessConfig {
            enabled,
            lan_discovery_enabled,
            relay_enabled,
            relay_url,
        } => {
            let expected_rev = bridge.snapshot().remote_access.revision;
            if relay_enabled && relay_url.trim().is_empty() {
                fail("请填写中继地址 / Enter a relay URL");
                return;
            }
            let clean_relay = if relay_enabled {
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
                    if updated.ok != Some(false) && updated.revision.is_some() {
                        let devices = std::mem::take(&mut s.remote_access.devices);
                        s.remote_access = decode_remote_access_state(Some(&updated), None);
                        s.remote_access.devices = devices;
                    }
                });
            } else {
                fail("远程访问设置未保存 / Remote access settings not saved")
            }
        }
        AppCommand::PairingRefresh(id, choice) => pairing::refresh(rpc, bridge, id, choice).await,
        AppCommand::CreateRemotePairing => {
            if let Ok(val) = rpc.remote_access_create_pairing().await
                && val.ok
                && !val.uri.is_empty()
            {
                let ttl = val.ttl_ms;
                let pairing_id = val.pairing_id;
                let uri = val.uri.as_str();
                let fp = derive_pairing_fingerprint(uri);
                bridge.update_snapshot(|s| {
                    s.remote_access.confirmation = None;
                    s.remote_access.expires = std::time::Instant::now()
                        .checked_add(std::time::Duration::from_millis(ttl));
                    s.remote_access.active_pairing = Some(RemotePairingSession {
                        pairing_id,
                        uri: uri.to_owned(),
                        fingerprint_6digit: fp,
                        expires_in_secs: (val.ttl_ms / 1000) as _,
                        confirmed: false,
                    });
                });
            } else {
                fail("无法创建配对 / Could not create pairing")
            }
        }
        AppCommand::EnableRemoteAndCreatePairing => {
            let current = bridge.snapshot().remote_access;
            let expected_rev = match rpc.remote_access_status().await {
                Ok(latest) if latest.ok != Some(false) => {
                    latest.revision.unwrap_or(current.revision)
                }
                _ => current.revision,
            };
            let clean_relay = if current.relay_enabled && !current.relay_url.trim().is_empty() {
                json!(current.relay_url.trim())
            } else {
                Value::Null
            };
            let enabled_ok = match rpc
                .remote_access_set_config(json!({
                    "expectedRevision": expected_rev,
                    "enabled": true,
                    "lanDiscoveryEnabled": true,
                    "relayUrl": clean_relay,
                }))
                .await
            {
                Ok(updated) if updated.ok != Some(false) && updated.enabled => {
                    bridge.update_snapshot(|s| {
                        let devices = std::mem::take(&mut s.remote_access.devices);
                        s.remote_access = decode_remote_access_state(Some(&updated), None);
                        s.remote_access.devices = devices;
                    });
                    true
                }
                _ => false,
            };
            if !enabled_ok {
                fail("未能开启手机端加密通道，请检查本地网络配置后重试。");
            } else if let Ok(val) = rpc.remote_access_create_pairing().await
                && val.ok
                && !val.uri.is_empty()
            {
                let ttl = val.ttl_ms;
                let pairing_id = val.pairing_id;
                let uri = val.uri.as_str();
                let fp = derive_pairing_fingerprint(uri);
                bridge.update_snapshot(|s| {
                    s.remote_access.confirmation = None;
                    s.remote_access.expires = std::time::Instant::now()
                        .checked_add(std::time::Duration::from_millis(ttl));
                    s.remote_access.active_pairing = Some(RemotePairingSession {
                        pairing_id,
                        uri: uri.to_owned(),
                        fingerprint_6digit: fp,
                        expires_in_secs: (val.ttl_ms / 1000) as _,
                        confirmed: false,
                    });
                });
            } else {
                fail("加密通道已开启，但未能生成配对二维码，请点击重试。");
            }
        }
        AppCommand::OpenOnboardingWizard { return_mode } => {
            bridge.update_snapshot(|s| {
                s.onboarding_reentry = s.settings_state.onboarding_completed == Some(true);
                s.onboarding_return_mode = return_mode;
                s.active_view_mode = crate::state::ShellViewMode::Onboarding;
                s.quick_provider_feedback = None;
            });
            bridge.send_ui_command(AppCommand::SetViewMode(
                crate::state::ShellViewMode::Onboarding,
            ));
            Box::pin(hydrate_wave4_domains_rpc(rpc, bridge)).await;
            bridge.update_snapshot(|s| s.local_ollama_probing = true);
            let probe = rpc.probe_local_ollama().await.ok();
            bridge.update_snapshot(|s| {
                s.local_ollama_probing = false;
                if let Some(p) = probe {
                    s.local_ollama = Some(p);
                }
            });
        }
        AppCommand::CompleteOnboarding => {
            let return_mode = bridge.snapshot().onboarding_return_mode;
            bridge.update_snapshot(|s| {
                s.settings_state.onboarding_completed = Some(true);
                s.onboarding_reentry = false;
                s.onboarding_return_mode = crate::state::ShellViewMode::Main;
                s.active_view_mode = return_mode;
            });
            let _ = rpc
                .update_settings_patch(json!({ "onboardingCompleted": true }))
                .await;
            bridge.send_ui_command(AppCommand::SetViewMode(return_mode));
        }
        AppCommand::ProbeLocalOllama => {
            bridge.update_snapshot(|s| s.local_ollama_probing = true);
            let probe = rpc.probe_local_ollama().await.ok();
            bridge.update_snapshot(|s| {
                s.local_ollama_probing = false;
                if let Some(p) = probe {
                    s.local_ollama = Some(p);
                }
            });
        }
        AppCommand::QuickAddProviderAndVerify(input) => {
            let zh = bridge.snapshot().locale.starts_with("zh");
            bridge.update_snapshot(|s| {
                s.quick_provider_feedback = Some(crate::state::QuickProviderFeedback {
                    pending: true,
                    ok: false,
                    message: if zh {
                        "正在验证连接并保存配置…"
                    } else {
                        "Verifying connection…"
                    }
                    .into(),
                });
            });
            let legacy_provider = match input.channel_id.as_str() {
                "anthropic"
                | "anthropic-compatible"
                | "glm-coding-plan-cn"
                | "glm-coding-plan-global"
                | "minimax-cn"
                | "minimax-global" => "anthropic",
                "deepseek" if input.base_url.trim_end_matches('/').ends_with("/anthropic") => {
                    "anthropic"
                }
                "google-ai" => "gemini",
                _ => "openai",
            };
            let mut payload = serde_json::Map::new();
            payload.insert("name".into(), json!(input.name.trim()));
            payload.insert("channelId".into(), json!(input.channel_id.trim()));
            if !input.service_template_id.trim().is_empty() {
                payload.insert(
                    "serviceTemplateId".into(),
                    json!(input.service_template_id.trim()),
                );
            }
            payload.insert("provider".into(), json!(legacy_provider));
            payload.insert("authMethod".into(), json!("api_key"));
            if !input.base_url.trim().is_empty() {
                payload.insert("baseUrl".into(), json!(input.base_url.trim()));
            }
            if !input.model.trim().is_empty() {
                payload.insert("model".into(), json!(input.model.trim()));
            }
            if !input.api_key.trim().is_empty() {
                payload.insert("apiKey".into(), json!(input.api_key.trim()));
            }
            match rpc.llm_provider_add(Value::Object(payload)).await {
                Ok(saved) => {
                    let group_id = saved
                        .group_id
                        .as_deref()
                        .unwrap_or(saved.id.as_str())
                        .to_owned();
                    match rpc.llm_provider_test(&saved.id).await {
                        Ok(tested) if tested.success => {
                            refresh_providers_and_catalog(rpc, bridge).await;
                            bridge.update_snapshot(|s| {
                                s.quick_provider_feedback =
                                    Some(crate::state::QuickProviderFeedback {
                                        pending: false,
                                        ok: true,
                                        message: if zh {
                                            format!("{} 已连通并启用。", input.name.trim())
                                        } else {
                                            format!("{} connected and ready.", input.name.trim())
                                        },
                                    });
                            });
                        }
                        Ok(tested) => {
                            let _ = rpc.llm_provider_remove_group(&group_id).await;
                            refresh_providers_and_catalog(rpc, bridge).await;
                            let detail = tested
                                .error
                                .filter(|e| !e.trim().is_empty())
                                .unwrap_or_else(|| {
                                    if zh {
                                        "连接验证失败，请核对密钥或模型名称。".into()
                                    } else {
                                        "Verification failed. Check your key or model.".into()
                                    }
                                });
                            bridge.update_snapshot(|s| {
                                s.quick_provider_feedback =
                                    Some(crate::state::QuickProviderFeedback {
                                        pending: false,
                                        ok: false,
                                        message: detail,
                                    });
                            });
                        }
                        Err(err) => {
                            let _ = rpc.llm_provider_remove_group(&group_id).await;
                            refresh_providers_and_catalog(rpc, bridge).await;
                            let msg = crate::state::delivery::error(&err, zh);
                            bridge.update_snapshot(|s| {
                                s.quick_provider_feedback =
                                    Some(crate::state::QuickProviderFeedback {
                                        pending: false,
                                        ok: false,
                                        message: msg,
                                    });
                            });
                        }
                    }
                }
                Err(err) => {
                    let msg = crate::state::delivery::error(&err, zh);
                    bridge.update_snapshot(|s| {
                        s.quick_provider_feedback = Some(crate::state::QuickProviderFeedback {
                            pending: false,
                            ok: false,
                            message: msg,
                        });
                    });
                }
            }
        }
        AppCommand::DiscoverLocalProjects => {
            let zh = bridge.snapshot().locale.starts_with("zh");
            bridge.update_snapshot(|s| {
                s.discovered_projects.scanning = true;
                s.discovered_projects.error = None;
            });
            match rpc.discover_local_projects(Some(12)).await {
                Ok(res) if res.ok => {
                    bridge.update_snapshot(|s| {
                        s.discovered_projects = crate::state::OnboardingDiscoveryState {
                            scanning: false,
                            scanned: true,
                            items: res.items,
                            truncated: res.truncated,
                            skipped_bound_count: res.skipped_bound_count.unwrap_or(0),
                            error: None,
                        };
                    });
                }
                Ok(_) => {
                    bridge.update_snapshot(|s| {
                        s.discovered_projects.scanning = false;
                        s.discovered_projects.scanned = true;
                        s.discovered_projects.error = Some(
                            if zh {
                                "暂时未能读取本机项目目录，请稍后重试或手动选择目录。"
                            } else {
                                "Could not scan local project directories. Try again or pick a folder."
                            }
                            .into(),
                        );
                    });
                }
                Err(err) => {
                    let msg = crate::state::delivery::error(&err, zh);
                    bridge.update_snapshot(|s| {
                        s.discovered_projects.scanning = false;
                        s.discovered_projects.scanned = true;
                        s.discovered_projects.error = Some(msg);
                    });
                }
            }
        }
        AppCommand::BatchCreateProjectBots(drafts) => {
            if drafts.is_empty() {
                return;
            }
            let total = drafts.len();
            let start_familiarize = if total > 1 { Some(false) } else { None };
            bridge.update_snapshot(|s| {
                s.batch_bot_progress = Some(crate::state::BatchBotCreateOutcome {
                    in_progress: true,
                    completed: 0,
                    total,
                    created_paths: Vec::new(),
                    failed_paths: Vec::new(),
                });
            });
            let default_runtime: Option<Value> = {
                let snap = bridge.snapshot();
                snap.runtime_directory
                    .entries
                    .iter()
                    .find(|e| e.admitted && e.kind != "peer")
                    .map(|e| {
                        json!({
                            "kind": e.kind,
                            "instanceId": e.instance_id,
                        })
                    })
            };
            let mut created_paths = Vec::new();
            let mut failed_paths = Vec::new();
            let mut last_ws = String::new();
            for (idx, draft) in drafts.into_iter().enumerate() {
                let res = rpc
                    .create_folder_bot_opts(&draft.display_name, &draft.path, start_familiarize)
                    .await;
                match res {
                    Ok(created) if created.ok && !created.workspace_id.is_empty() => {
                        let id = created.workspace_id;
                        last_ws = id.clone();
                        let mut parts = json!(draft.avatar);
                        if let Some(obj) = parts.as_object_mut() {
                            obj.retain(|k, v| {
                                !v.is_null()
                                    && matches!(
                                        k.as_str(),
                                        "shape" | "color" | "head" | "neck" | "backdrop"
                                    )
                            });
                        }
                        let mut patch = json!({
                            "workspaceId": id,
                            "avatarParts": parts,
                        });
                        if let Some(ref rt) = default_runtime {
                            patch["runtimeBinding"] = rt.clone();
                        }
                        let _ = rpc.update_bot_profile(patch).await;
                        created_paths.push(draft.path);
                    }
                    Ok(_) => {
                        failed_paths.push((draft.path, "创建未确认".into()));
                    }
                    Err(err) => {
                        let msg = crate::state::delivery::error(
                            &err,
                            bridge.snapshot().locale.starts_with("zh"),
                        );
                        failed_paths.push((draft.path, msg));
                    }
                }
                bridge.update_snapshot(|s| {
                    s.batch_bot_progress = Some(crate::state::BatchBotCreateOutcome {
                        in_progress: idx + 1 < total,
                        completed: idx + 1,
                        total,
                        created_paths: created_paths.clone(),
                        failed_paths: failed_paths.clone(),
                    });
                });
            }
            if !created_paths.is_empty() {
                let _ = surfaces::reload_roster(rpc, bridge, &last_ws).await;
                bridge.update_snapshot(|s| {
                    s.discovered_projects
                        .items
                        .retain(|it| !created_paths.contains(&it.path));
                });
            }
        }
        AppCommand::SetSyncRuntimeQuotas(enabled) => {
            bridge.update_snapshot(|s| {
                s.settings_state.sync_runtime_quotas = enabled;
                if !enabled {
                    s.usage_state
                        .channels
                        .retain(|ch| ch.runtime_kind == "peer");
                }
            });
            let _ = rpc
                .update_settings_patch(json!({ "syncRuntimeQuotas": enabled }))
                .await;
            if enabled {
                crate::state::usage_refresh::start(rpc.clone(), bridge.clone(), false);
            }
        }
        AppCommand::RevokeRemoteDevice(device_id) => {
            crate::state::delivery::check(
                bridge,
                rpc.remote_access_revoke_device(&device_id).await,
            );
        }
        AppCommand::UpdateBotProfile {
            edit,
            workspace_id,
            display_name,
            avatar,
            avatar_source_path,
            runtime_binding,
            ..
        } => {
            let mut patch = serde_json::Map::new();
            patch.insert("workspaceId".to_owned(), json!(workspace_id));
            if let Some(name) = display_name {
                patch.insert("displayName".to_owned(), json!(name));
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
            if let Some(path) = avatar_source_path {
                patch.insert("avatarSourcePath".into(), json!(path));
            }
            if let Some(ref rt) = runtime_binding {
                patch.insert("runtimeBinding".to_owned(), json!(rt.sanitized_for_rpc()));
            }
            let accepted = crate::state::delivery::check(
                bridge,
                rpc.update_bot_profile(Value::Object(patch)).await,
            );
            let saved = accepted && surfaces::reload(rpc, bridge, &workspace_id).await;
            if accepted && !saved {
                fail("无法重新读取机器人资料 / Could not reload bot profile");
            }
            bridge.update_snapshot(|s| {
                s.profile_results
                    .insert((workspace_id, runtime_binding.is_some()), (edit, saved));
            });
        }
        AppCommand::LoadBotMemory(workspace_id) => {
            tokio::join!(
                refresh_memory(rpc, bridge, workspace_id.clone()),
                directories::refresh(rpc, bridge, &workspace_id)
            );
        }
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
                .is_ok_and(|r| r.ok)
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
                .is_ok_and(|r| r.ok == Some(true))
            {
                fail("记忆建议处理未确认，请刷新后重试");
            }
            refresh_memory(rpc, bridge, workspace_id).await;
        }
        AppCommand::CreateAutomation(item) => {
            if item.workspace_id.is_empty() || item.prompt.trim().is_empty() {
                fail("请选择机器人并填写任务内容");
                return;
            }
            let op_id = next_operation_id("routine-create");
            if !rpc
                .routine_create(json!({
                    "operationId": op_id,
                    "definition": {
                        "name": item.title,
                        "prompt": item.prompt,
                        "targetKind": "bot",
                        "targetId": item.workspace_id,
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
                .await
                .is_ok_and(|r| r.ok && r.routine.as_ref().is_some_and(|rt| !rt.id.is_empty()))
            {
                fail("未能创建自动化，请检查时间、时区和任务内容。")
            } else {
                bridge.update_snapshot(|s| s.automation_created = Some(std::time::Instant::now()));
            }
            refresh_automations(rpc, bridge).await;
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
                .is_ok_and(|v| v.ok)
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
                .is_ok_and(|v| v.ok != Some(false) && v.globally_paused == Some(paused))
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
            if crate::state::delivery::check(
                bridge,
                rpc.routine_run_now(&routine_id, rev, &op_id).await,
            ) {
                bridge.update_snapshot(|s| s.automation_accepted = Some(std::time::Instant::now()));
            }
            refresh_automations(rpc, bridge).await;
        }
        AppCommand::ToggleSkillEnabled {
            skill_id,
            path,
            enabled,
        } => {
            if !rpc
                .skill_set_enabled(&skill_id, path.as_deref(), enabled)
                .await
                .is_ok_and(|v| {
                    decode_installed_skills(&v)
                        .iter()
                        .any(|s| s.skill_id == skill_id && s.enabled == enabled)
                })
            {
                fail("技能状态未确认，请刷新后重试")
            }
            surfaces::skills(rpc, bridge).await;
        }
        AppCommand::InstallMarketSkill {
            market,
            slug,
            workspace_id,
        } => {
            let result = if market == "qoder" {
                rpc.skills_qoder_install(&slug, workspace_id.as_deref())
                    .await
            } else {
                rpc.skills_skillhub_install(&slug, workspace_id.as_deref())
                    .await
            };
            if !result.is_ok_and(|r| {
                r.ok && if market == "qoder" {
                    r.installed_skill_id.is_some()
                } else {
                    r.skill_id.is_some()
                }
            }) {
                fail("未能安装技能，请检查来源与目标目录。")
            }
            surfaces::skills(rpc, bridge).await;
        }
        AppCommand::ToggleMcpServerEnabled { server_id, enabled } => {
            if !rpc
                .mcp_set_enabled(&server_id, enabled)
                .await
                .is_ok_and(|v| v.id == server_id && v.enabled == Some(enabled))
            {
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
    if saving {
        bridge.update_snapshot(|s| {
            s.settings_saved = s.command_error.is_none().then(std::time::Instant::now)
        });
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
        chat_ambient_style: 0,
        chat_ambient_flow: true,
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
        onboarding_completed: Some(true),
        sync_runtime_quotas: true,
    };

    snapshot.runtime_directory = RuntimeDirectoryState {
        manifests: vec![],
        guides: Default::default(),
        configured: vec![],
        load_failed: false,
        default_instance_id: "local:peer".to_owned(),
        revision: 1,
        active_pool_processes: 2,
        idle_pool_processes: 1,
        last_install_status: None,
        entries: vec![
            RuntimeDirectoryEntry {
                command_preview: None,
                account_status: String::new(),
                status_diagnostic: None,
                companion_version: None,
                resolved_path: None,
                catalog_unverified: false,
                instance_id: "local:peer".to_owned(),
                kind: "peer".to_owned(),
                acp_product_id: None,
                display_name: "Peer Core".to_owned(),
                version_label: "v0.2.0-rc.1".to_owned(),
                protocol_label: "Peer Core".to_owned(),
                probe_state: "ready".into(),
                status_label: "已就绪".to_owned(),
                admitted: true,
                is_builtin: true,
                is_default: true,
                auth_mode_label: "Peer Core · 订阅与账本".to_owned(),
                binary_path: Some("peer-native (in-process)".to_owned()),
                effective_config: None,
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
                command_preview: None,
                account_status: String::new(),
                status_diagnostic: None,
                companion_version: None,
                resolved_path: None,
                catalog_unverified: false,
                instance_id: "local:codex".to_owned(),
                kind: "codex".to_owned(),
                acp_product_id: Some("codex-acp".to_owned()),
                display_name: "Codex".to_owned(),
                version_label: "v0.42.0".to_owned(),
                protocol_label: "ACP".to_owned(),
                probe_state: "connected".into(),
                status_label: "已连接".to_owned(),
                admitted: true,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "ChatGPT OAuth · 独立窗口配额".to_owned(),
                binary_path: Some("/usr/local/bin/codex".to_owned()),
                effective_config: None,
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
                command_preview: None,
                account_status: String::new(),
                status_diagnostic: None,
                companion_version: None,
                resolved_path: None,
                catalog_unverified: false,
                instance_id: "local:claude_code".to_owned(),
                kind: "claude_code".to_owned(),
                acp_product_id: Some("claude-acp".to_owned()),
                display_name: "Claude Code".to_owned(),
                version_label: "v1.0.88".to_owned(),
                protocol_label: "ACP".to_owned(),
                probe_state: "connected".into(),
                status_label: "已连接".to_owned(),
                admitted: true,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "Anthropic 订阅 · 5h + 周额度".to_owned(),
                binary_path: Some("/usr/local/bin/claude".to_owned()),
                effective_config: None,
                config_dir: Some("~/.claude".to_owned()),
                idle_release_minutes: 10,
                managed_install_supported: true,
                cli_missing: false,
                diagnostic: None,
                models: vec!["claude-sonnet-4-5".to_owned(), "claude-opus-4-1".to_owned()],
                efforts: vec!["medium".to_owned(), "high".to_owned(), "max".to_owned()],
            },
            RuntimeDirectoryEntry {
                command_preview: None,
                account_status: String::new(),
                status_diagnostic: None,
                companion_version: None,
                resolved_path: None,
                catalog_unverified: false,
                instance_id: "local:gemini".to_owned(),
                kind: "acp".to_owned(),
                acp_product_id: Some("gemini".to_owned()),
                display_name: "Gemini CLI".to_owned(),
                version_label: "v0.19.2".to_owned(),
                protocol_label: "ACP".to_owned(),
                probe_state: "uninstalled".into(),
                status_label: "未安装".to_owned(),
                admitted: false,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "Google OAuth".to_owned(),
                binary_path: None,
                effective_config: None,
                config_dir: Some("~/.gemini".to_owned()),
                idle_release_minutes: 10,
                managed_install_supported: true,
                cli_missing: true,
                diagnostic: Some("未在 PATH 检测到可执行文件，支持一键受管部署。".to_owned()),
                models: Vec::new(),
                efforts: Vec::new(),
            },
            RuntimeDirectoryEntry {
                command_preview: None,
                account_status: String::new(),
                status_diagnostic: None,
                companion_version: None,
                resolved_path: None,
                catalog_unverified: false,
                instance_id: "local:qoder".to_owned(),
                kind: "acp".to_owned(),
                acp_product_id: Some("qoder".to_owned()),
                display_name: "Qoder".to_owned(),
                version_label: "v1.4.0".to_owned(),
                protocol_label: "ACP".to_owned(),
                probe_state: "connected".into(),
                status_label: "已连接".to_owned(),
                admitted: true,
                is_builtin: false,
                is_default: false,
                auth_mode_label: "本机 CLI 凭据".to_owned(),
                binary_path: Some("/usr/local/bin/qoder".to_owned()),
                effective_config: None,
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
            fast_mode: None,
            kind: "peer".to_owned(),
            instance_id: Some("local:peer".to_owned()),
            model: Some("claude-sonnet-4-5".to_owned()),
            effort: Some("high".to_owned()),
            acp_product_id: None,
        },
        fallback: Some(RuntimeBinding {
            fast_mode: None,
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
                    fast_mode: None,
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
                    fast_mode: None,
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
                    fast_mode: None,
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(185),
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(294),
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(212),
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(418),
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(336),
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(495),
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
            priced: true,
            cost: crate::rpc::usage::NativeCosts::usd(384),
            calls: 48,
            runtime_kind: "peer".to_owned(),
        },
    ];

    snapshot.usage_state = UnifiedUsageState {
        quota_loading: false,
        quota_error: false,
        channels: quota_channels,
        daily_points,
        attribution: vec![
            UsageAttributionRow {
                label: "claude-sonnet-4-5".to_owned(),
                sub_label: "Peer Core · 主对话与规划".to_owned(),
                tokens: 2_480_000,
                priced: true,
                cost: crate::rpc::usage::NativeCosts::usd(1120),
                share_pct: 47,
            },
            UsageAttributionRow {
                label: "gpt-5.4-codex".to_owned(),
                sub_label: "Codex ACP · 隔离工作树实现".to_owned(),
                tokens: 1_910_000,
                priced: true,
                cost: crate::rpc::usage::NativeCosts::usd(860),
                share_pct: 36,
            },
            UsageAttributionRow {
                label: "glm-4.7-plus".to_owned(),
                sub_label: "智谱编码套餐 · 检索与归档".to_owned(),
                tokens: 935_000,
                priced: true,
                cost: crate::rpc::usage::NativeCosts::usd(344),
                share_pct: 17,
            },
        ],
        heatmap: (1..=28)
            .map(|day| UsageHeatmapCell {
                date: format!("2026-12-{day:02}"),
                level: ((day * 3) % 5) as u8,
                calls: (day * 4) % 55 + 5,
                total_tokens: ((day as u64) * 180_000) + 90_000,
                cost: crate::rpc::usage::NativeCosts::usd(((day as u64) * 47) + 12),
                priced: true,
            })
            .collect(),
        total_tokens: 5_325_000,
        priced: true,
        hourly: false,
        engines: Vec::new(),
        total_cost: crate::rpc::usage::NativeCosts::usd(2_324),
        total_calls: 301,
        cache_hit_rate_pct: 64,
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
        confirmation: None,
        expires: None,
        routes_ready: 0,
        cleanup_pending: 0,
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
        release_notes: "v0.2.0-rc.1 Wave 4：10 分区全幅设置中心、实时猫猫工坊、四层统一用量、Cmd+K 全局检索、自动化守望与 Skills/Qoder/MCP 能力工作台。".to_owned(),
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

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn catalog_fixture(dir: &mut RuntimeDirectoryState) {
    dir.manifests = [
        ("codex", "Codex CLI", true),
        ("cursor", "Cursor Agent", false),
        ("opencode", "OpenCode", true),
        ("antigravity", "Google Antigravity", false),
        ("claude_code", "Claude Code", true),
        ("gemini", "Gemini CLI", false),
        ("omp", "OMP", true),
    ]
    .map(|(id, name, managed)| (id.into(), name.into(), managed))
    .into();
    dir.entries.truncate(2);
    let base = dir.entries.pop().unwrap();
    for (id, label, _) in dir.manifests.iter().take(4) {
        let mut e = base.clone();
        e.kind = id.clone();
        e.instance_id = format!("local:{id}");
        e.acp_product_id = Some(id.clone());
        e.display_name = label.clone();
        e.admitted = true;
        e.cli_missing = false;
        e.version_label = match id.as_str() {
            "codex" => "0.179.0",
            "cursor" => "2026.12",
            "opencode" => "1.2.1",
            _ => "1.1.0",
        }
        .into();
        dir.entries.push(e);
    }
    for (id, desc, cmd) in [
        (
            "claude_code",
            "Anthropic Claude Code CLI",
            "npm install -g @anthropic-ai/claude-code",
        ),
        (
            "gemini",
            "Google Gemini CLI ACP agent",
            "npm install -g @google/gemini-cli",
        ),
    ] {
        dir.guides.insert(
            id.into(),
            crate::rpc::settings::InstallGuide {
                description: Some(desc.into()),
                command: Some(cmd.into()),
                ..Default::default()
            },
        );
    }
    let omp: peer_contract::wire::Manifest = serde_json::from_str(include_str!(
        "../../../packages/runtime-manifest/manifests/omp.json"
    ))
    .unwrap();
    let catalog = peer_contract::wire::ManifestCatalog {
        manifests: vec![omp],
        schema_version: None,
    };
    dir.guides
        .extend(decode_runtime_directory(None, Some(&catalog), None, None).guides);
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn unready_fixture(dir: &mut RuntimeDirectoryState) {
    for (i, n) in [(0, 11), (1, 9), (4, 8)] {
        let e = &mut dir.entries[i];
        e.status_label = "已就绪".into();
        if i == 4 {
            e.version_label = "1.6.1".into();
        }
        e.models = (1..=n).map(|i| format!("Model {i}")).collect();
    }
    dir.manifests.push(("pi".into(), "Pi".into(), true));
    dir.guides.insert(
        "pi".into(),
        crate::rpc::settings::InstallGuide {
            login_hint: Some("Use the agent’s native sign-in flow.".into()),
            executable: Some("pi-acp".into()),
            ..Default::default()
        },
    );
    dir.configured.push(serde_json::from_value(json!({"instanceId":"local:pi","manifestId":"pi","displayName":"Pi","enabled":true,"authMode":"byos"})).unwrap());
    dir.entries.push(RuntimeDirectoryEntry {
        resolved_path: None,
        catalog_unverified: false,
        instance_id: "local:pi".into(),
        display_name: "Pi".into(),
        kind: "acp".into(),
        acp_product_id: Some("pi".into()),
        admitted: false,
        models: vec![],
        efforts: vec![],
        version_label: "0.0.35".into(),
        probe_state: "auth_required".into(),
        status_label: "需登录".into(),
        auth_mode_label: "本机账号".into(),
        diagnostic: Some("session_new · runtime_acp_auth_required".into()),
        binary_path: None,
        effective_config: None,
        config_dir: None,
        ..dir.entries[1].clone()
    });
}

#[cfg(test)]
mod observation_tests {
    #[test]
    fn r21_pi_sparse_result_does_not_replace_observed_siblings() {
        let mut s = RuntimeSnapshot::default();
        apply_wave4_verification_fixture(&mut s);
        catalog_fixture(&mut s.runtime_directory);
        unready_fixture(&mut s.runtime_directory);
        let pi = s.runtime_directory.entries.pop().unwrap();
        let config = s.runtime_directory.configured.pop().unwrap();
        let before = s.runtime_directory.entries.clone();
        let mut bare = s.runtime_directory.clone();
        bare.revision += 1;
        bare.configured.push(config);
        bare.entries.push(pi.clone());
        for row in bare.entries.iter_mut().filter(|e| !e.is_builtin) {
            row.models.clear();
            row.efforts.clear();
            row.version_label = "本地".into();
            row.admitted = false;
        }
        let mut staged = bare.clone();
        let mut catalog = s.runtime_catalog.clone();
        retain_observations(&s, &mut catalog, &mut staged);
        s.runtime_directory = staged;
        assert_eq!(s.runtime_directory.entries[..before.len()], before);
        *bare.entries.last_mut().unwrap() = pi.clone();
        merge_probe(&mut s, bare, catalog, &pi.instance_id);
        assert_eq!(s.runtime_directory.entries[..before.len()], before);
        for (i, n) in [(0, 11), (1, 9), (4, 8)] {
            assert_eq!(s.runtime_directory.entries[i].models.len(), n);
            assert!(s.runtime_directory.entries[i].admitted);
        }
        assert_eq!(s.runtime_directory.entries.last(), Some(&pi));
    }

    use super::*;
    #[test]
    fn runtime_pick_unversioned_and_repeated_probe_preserves_matching_accounts_only() {
        let list: peer_contract::wire::Instances = serde_json::from_value(json!({"revision":7,"instances":[{"instanceId":"peer-builtin","manifestId":"peer","kind":"peer"},{"instanceId":"alpha","manifestId":"codex","kind":"codex"},{"instanceId":"beta","manifestId":"codex","kind":"codex"}]})).unwrap();
        let probes: Vec<peer_contract::responses::ProbeResult> = serde_json::from_value(json!([{"instanceId":"beta","manifestId":"codex","kind":"codex","admitted":true,"state":"ready","authState":"authenticated","protocolState":"passed","installState":"installed","version":"1.5","installationPath":"/opt/codex","capabilities":{"supportsDirectChat":true,"supportsPersistentThread":true,"supportsMidTurnSteer":true,"supportsApprovalBridge":"host","supportsMcpPassthrough":true,"supportsBrowserNative":true,"supportsResume":true,"supportsCancel":true,"supportsPreDispatchRoundLimit":true,"supportsProcessTreeContainment":true,"supportsImageInput":true,"quotaSource":"combined","models":["m"],"efforts":["high"]}}])).unwrap();
        let catalog = |p: &[peer_contract::responses::ProbeResult]| {
            decode_runtime_catalog_with_llm(None, Some(&list), None, p, None, None)
        };
        let directory = |p: Option<&[peer_contract::responses::ProbeResult]>| {
            decode_runtime_directory(Some(&list), None, p, None)
        };
        let snap = RuntimeSnapshot {
            runtime_catalog: catalog(&probes),
            runtime_directory: directory(Some(&probes)),
            ..Default::default()
        };
        assert!(crate::rpc::runtime::probe_current(Some(&list), Some(7)));
        let mut fast = catalog(&[]);
        let mut dir = directory(None);
        retain_observations(&snap, &mut fast, &mut dir);
        assert!(fast.engines[1].models.is_empty());
        assert_eq!(fast.engines[2].models[0].id, "m");
        assert_eq!(fast.engines[2].supported_efforts, ["high"]);
        assert_eq!(dir.entries[2].models, ["m"]);
        assert_eq!(dir.entries[2].version_label, "1.5");
        assert!(dir.entries[2].admitted);
        assert!(!crate::rpc::runtime::probe_current(Some(&list), Some(6)));
        dir.revision = 8;
        let mut reset = catalog(&[]);
        retain_observations(&snap, &mut reset, &mut dir);
        assert_eq!(reset.engines[2].models[0].id, "m");
        dir.configured[2].config_dir = Some("/another/account".into());
        let mut changed = catalog(&[]);
        retain_observations(&snap, &mut changed, &mut dir);
        assert!(changed.engines[2].models.is_empty());
    }
}

// Core replaces the entire spendBudget. Retain the original revision,
// reset timezone, thresholds, shared scope and any recorded anchor.
fn edit_budget(current: &Value, revision: &str, limit: String) -> Option<Value> {
    if revision.is_empty() || current["revision"] != revision {
        return None;
    }
    let mut config = match &current["config"] {
        Value::Null => json!({}),
        v if v.is_object() => v.clone(),
        _ => return None,
    };
    config["enabled"] = json!(true);
    config["monthlyLimitUsd"] = json!(limit);
    Some(config)
}
#[test]
fn budget_changes_only_the_explicit_limit() {
    let prior = json!({"revision":"rev1","config":{"monthlyLimitUsd":"33","resetTimezone":"UTC","anchor":{"amountUsd":"1"},"sharedProjectKey":"a"}});
    assert!(edit_budget(&prior, "rev2", "20".into()).is_none());
    let mut expected = prior["config"].clone();
    expected["monthlyLimitUsd"] = json!("20");
    expected["enabled"] = json!(true);
    assert_eq!(edit_budget(&prior, "rev1", "20".into()), Some(expected));
}
fn usd_limit(input: &str, currency: &str) -> Option<String> {
    let amount = input.trim();
    let (whole, cents) = amount.split_once('.').unwrap_or((amount, ""));
    if currency != "USD"
        || whole.is_empty()
        || amount.ends_with('.')
        || cents.len() > 2
        || !whole
            .bytes()
            .chain(cents.bytes())
            .all(|c| c.is_ascii_digit())
        || !amount.bytes().any(|b| matches!(b, b'1'..=b'9'))
    {
        return None;
    }
    Some(format!("{}.{:0<2}", whole.parse::<u64>().ok()?, cents))
}
#[test]
fn budget_unit_and_precision() {
    for raw in ["0", "1.", "0.001", "1.234", "NaN", "inf", "-2", "1e3", ""] {
        assert!(usd_limit(raw, "USD").is_none());
    }
    assert_eq!(usd_limit("10", "CNY"), None);
    assert_eq!(usd_limit("10.4", "USD").as_deref(), Some("10.40"));
}

fn recent_probe(
    last: Option<(u64, u64, std::time::Instant)>,
    generation: u64,
    revision: u64,
) -> bool {
    last.is_some_and(|(g, r, t)| {
        g == generation && r == revision && t.elapsed() < std::time::Duration::from_secs(2)
    })
}
#[test]
fn directory_probe_dedup_resets_on_reconnect_or_revision() {
    let last = Some((1, 3, std::time::Instant::now()));
    assert!(recent_probe(last, 1, 3));
    assert!(!recent_probe(last, 2, 3));
    assert!(!recent_probe(last, 1, 4));
    assert!(!recent_probe(None, 1, 3));
}

#[test]
fn r45_redact_settings_error_detail_strips_paths_and_secrets() {
    let raw = "invalid type at /Users/alice/.peer-agent/llm-providers.json: sk-secret12345 https://api.example.com/v1 Bearer eyJhbGciOiJIUzI1NiJ9";
    let cleaned = redact_settings_error_detail(raw);
    assert!(!cleaned.contains("/Users/alice"));
    assert!(!cleaned.contains("sk-secret"));
    assert!(!cleaned.contains("eyJhbG"));
    assert!(!cleaned.contains("https://"));
    assert!(cleaned.contains("invalid type"));
}
