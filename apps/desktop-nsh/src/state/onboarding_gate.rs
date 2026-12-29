//! Two-stage zero-hijack first-run onboarding gate (Item #758).
//!
//! Guarantees that existing users upgrading from any prior release NEVER get
//! intercepted into the onboarding canvas:
//! 1. Fast check (0 ms, purely from bootstrap snapshot): any non-global project Bot,
//!    workspace, group chat, or non-empty activity/preview/session counter immediately
//!    keeps `ShellViewMode::Main` and silently persists `onboardingCompleted = true`.
//! 2. Deep check (<30 ms local Core reads, zero CLI process spawns): only for an
//!    apparently clean global-only install, checks providers, configured external
//!    instances, and global Peer conversation history. Any trace marks completed
//!    silently; RPC errors fail-open into `ShellViewMode::Main` without locking the user.

#![forbid(unsafe_code)]

use super::{AppCommand, PeerRpcClient, RuntimeBridge, RuntimeSnapshot, ShellViewMode};
use peer_contract::{responses::Provider, wire::Instance};
use serde_json::json;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FastDecision {
    AlreadyCompleted,
    ExistingUser,
    NeedsDeepCheck,
}

/// Pure fast-path classifier executed immediately after `apply_bootstrap`.
pub(crate) fn classify_bootstrap_fast(snap: &RuntimeSnapshot) -> FastDecision {
    if snap.settings_state.onboarding_completed == Some(true) {
        return FastDecision::AlreadyCompleted;
    }
    let has_project_bot = snap.bots.iter().any(|b| !b.is_global());
    if has_project_bot || !snap.workspaces.is_empty() || !snap.groups.is_empty() {
        return FastDecision::ExistingUser;
    }
    let has_activity = snap.bots.iter().any(|b| {
        !b.preview.trim().is_empty()
            || b.active_session_total > 0
            || b.history_session_total > 0
            || !b.active_sessions.is_empty()
            || !b.active_workers.is_empty()
    });
    if has_activity {
        return FastDecision::ExistingUser;
    }
    let loaded_history = snap
        .conversations
        .values()
        .any(|c| !c.messages.is_empty() || c.has_older);
    if loaded_history {
        return FastDecision::ExistingUser;
    }
    FastDecision::NeedsDeepCheck
}

/// Pure deep-check classifier on lightweight local-file Core responses.
pub(crate) fn has_deep_existing_traces(
    providers: &[Provider],
    instances: &[Instance],
    global_conv_has_history: bool,
) -> bool {
    if global_conv_has_history {
        return true;
    }
    let has_provider = providers.iter().any(|p| {
        p.enabled.unwrap_or(true)
            && (p.api_key_configured == Some(true)
                || p.oauth_configured == Some(true)
                || p.channel_id.as_deref() == Some("ollama"))
    });
    if has_provider {
        return true;
    }
    instances.iter().any(|inst| {
        if inst.builtin == Some(true) {
            return false;
        }
        let kind = inst
            .kind
            .as_deref()
            .or(inst.manifest_id.as_deref())
            .unwrap_or("");
        let id = inst.instance_id.as_deref().unwrap_or("");
        kind != "peer"
            && id != "peer-builtin"
            && id != "local:peer"
            && inst.enabled.unwrap_or(true)
            && !id.is_empty()
    })
}

/// Counts total ready execution brains across both flywheels:
/// each admitted external CLI/ACP engine + 1 if built-in `Peer Core` has at least one ready model.
pub(crate) fn ready_brain_count(snap: &RuntimeSnapshot) -> usize {
    let external = snap
        .runtime_directory
        .entries
        .iter()
        .filter(|e| e.kind != "peer" && e.admitted)
        .count();
    let peer_core_ready = is_peer_core_ready(snap);
    external + usize::from(peer_core_ready)
}

pub(crate) fn is_peer_core_ready(snap: &RuntimeSnapshot) -> bool {
    if snap
        .runtime_catalog
        .engines
        .iter()
        .any(|e| e.kind == "peer" && !e.models.is_empty())
    {
        return true;
    }
    snap.providers.iter().any(|p| {
        p.api_key_configured
            || p.oauth_status.as_deref() == Some("connected")
            || p.channel_id == "ollama"
    })
}

async fn mark_completed_silently(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    bridge.update_snapshot(|s| {
        s.settings_state.onboarding_completed = Some(true);
        s.active_view_mode = ShellViewMode::Main;
    });
    let _ = rpc
        .update_settings_patch(json!({ "onboardingCompleted": true }))
        .await;
}

/// Asynchronous zero-hijack router spawned once after `apply_bootstrap`.
pub(crate) fn evaluate_after_bootstrap(rpc: PeerRpcClient, bridge: Arc<RuntimeBridge>) {
    // The dedicated self-test starts with an in-process model and no provider
    // setup. Do not suggest signing in or probe local services on this build.
    if cfg!(feature = "local-selftest") || std::env::var_os("PEER_NSH_CAPTURE_SUITE").is_some() {
        return;
    }
    let snap = bridge.snapshot();
    match classify_bootstrap_fast(&snap) {
        FastDecision::AlreadyCompleted => {}
        FastDecision::ExistingUser => {
            tokio::spawn(async move {
                mark_completed_silently(&rpc, &bridge).await;
            });
        }
        FastDecision::NeedsDeepCheck => {
            let global_ws = snap
                .bots
                .iter()
                .find(|b| b.is_global())
                .map(|b| b.workspace_id.clone());
            tokio::spawn(async move {
                let providers_res = rpc.llm_providers_list().await;
                let instances_res = rpc.runtime_instances_list().await;
                let conv_res = match global_ws.as_deref() {
                    Some(ws) => Some(
                        rpc.read_conversation(&super::conversation_request(ws, None))
                            .await,
                    ),
                    None => None,
                };
                // Fail-open into Main on transient Core error without persisting completed=true.
                let (Ok(providers), Ok(instances)) = (providers_res, instances_res) else {
                    return;
                };
                let conv_has_history = match conv_res {
                    Some(Ok(page)) => !page.messages.is_empty() || page.has_older,
                    Some(Err(_)) => return,
                    None => false,
                };
                if has_deep_existing_traces(&providers, &instances.instances, conv_has_history) {
                    mark_completed_silently(&rpc, &bridge).await;
                } else {
                    bridge.update_snapshot(|s| {
                        s.onboarding_reentry = false;
                        s.onboarding_return_mode = ShellViewMode::Main;
                        s.active_view_mode = ShellViewMode::Onboarding;
                        s.local_ollama_probing = true;
                    });
                    bridge.send_ui_command(AppCommand::SetViewMode(ShellViewMode::Onboarding));
                    let probe_rpc = rpc.clone();
                    let probe_bridge = Arc::clone(&bridge);
                    tokio::spawn(async move {
                        let probe = probe_rpc.probe_local_ollama().await.ok();
                        probe_bridge.update_snapshot(|s| {
                            s.local_ollama_probing = false;
                            if let Some(p) = probe {
                                s.local_ollama = Some(p);
                            }
                        });
                    });
                    crate::state_wave4::hydrate_wave4_domains_rpc(&rpc, &bridge).await;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{BotKind, BotListItem, BotProfileSummary, WorkspaceSummary};

    fn global_only_snapshot() -> RuntimeSnapshot {
        let mut s = RuntimeSnapshot::default();
        s.bots.push(BotListItem {
            workspace_id: "ws-global".into(),
            bot_id: "ws-global".into(),
            logical_conversation_id: "bot:ws-global".into(),
            profile: BotProfileSummary {
                display_name: "Peer".into(),
                kind: BotKind::Global,
                ..Default::default()
            },
            ..Default::default()
        });
        s
    }

    #[test]
    fn legacy_upgrade_zero_hijack() {
        // 1. Explicit onboardingCompleted = true
        let mut s1 = global_only_snapshot();
        s1.settings_state.onboarding_completed = Some(true);
        assert_eq!(classify_bootstrap_fast(&s1), FastDecision::AlreadyCompleted);

        // 2. Existing project Bot -> fast skip
        let mut s2 = global_only_snapshot();
        s2.bots.push(BotListItem {
            workspace_id: "ws-proj".into(),
            profile: BotProfileSummary {
                display_name: "DaPi".into(),
                kind: BotKind::Project,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(classify_bootstrap_fast(&s2), FastDecision::ExistingUser);

        // 3. Existing bound workspace -> fast skip
        let mut s3 = global_only_snapshot();
        s3.workspaces.push(WorkspaceSummary {
            id: "ws-1".into(),
            name: Some("repo".into()),
            path: "/Users/demo/repo".into(),
        });
        assert_eq!(classify_bootstrap_fast(&s3), FastDecision::ExistingUser);

        // 4. Only global Bot, but has conversation preview/history -> fast skip
        let mut s4 = global_only_snapshot();
        s4.bots[0].preview = "你好，帮我查一下".into();
        assert_eq!(classify_bootstrap_fast(&s4), FastDecision::ExistingUser);

        // 5. Clean global-only install (even with createdAt populated in last_active_at!) -> NeedsDeepCheck
        let mut s5 = global_only_snapshot();
        s5.bots[0].last_active_at = Some("2026-12-25T06:14:07.809Z".into());
        assert_eq!(classify_bootstrap_fast(&s5), FastDecision::NeedsDeepCheck);

        // 6. Deep check: configured API key provider -> existing user
        let prov: Provider = serde_json::from_value(json!({
            "id": "p1",
            "enabled": true,
            "apiKeyConfigured": true
        }))
        .unwrap();
        assert!(has_deep_existing_traces(&[prov], &[], false));

        // 7. Deep check: configured external CLI instance -> existing user
        let ext = Instance {
            instance_id: Some("codex-default".into()),
            kind: Some("codex".into()),
            enabled: Some(true),
            ..Default::default()
        };
        assert!(has_deep_existing_traces(&[], &[ext], false));

        // 8. Deep check: global history present -> existing user; all empty -> fresh install!
        assert!(has_deep_existing_traces(&[], &[], true));
        let builtin = Instance {
            instance_id: Some("peer-builtin".into()),
            manifest_id: Some("peer".into()),
            builtin: Some(true),
            enabled: Some(true),
            ..Default::default()
        };
        assert!(!has_deep_existing_traces(&[], &[builtin], false));
    }
}
