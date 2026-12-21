//! Modular Wave 4 shell overlay & Settings Center callback binder (keeps `shell.rs`
//! slim while wiring Settings Center, Bot Drawer, Usage Modal, `Cmd+K` Search,
//! Bot Onboarding, Automation Center, and Skills/Qoder/MCP Workbench to `RuntimeBridge`
//! and `OverlayAirspaceCoordinator`).

#![forbid(unsafe_code)]

use std::{rc::Rc, sync::Arc};

use nsh_core::{element::View, prelude::*};

use crate::{
    rpc::{
        AutomationRoutineItem, BotAvatarModel, BotMemoryState, CapabilityWorkbenchTab,
        FullSettingsState, LlmProviderRecord, McpServerRecord, RuntimeBinding, SettingsSection,
        UpdateChannelPreference, WorkspaceAccessLevel,
    },
    state::{AppCommand, RightPanelRoute, RuntimeBridge, RuntimeSnapshot, ShellViewMode},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        automations::{AutomationCallbacks, automation_center_overlay},
        bot_settings::{BotDrawerCallbacks, BotDrawerTab, bot_settings_drawer_overlay},
        capabilities::{CapabilityCallbacks, capability_workbench_overlay},
        fda_guide::FdaGuideAction,
        i18n::Locale,
        modals::{
            OnboardingCallbacks, SearchJumpAction, UsageModalCallbacks,
            bot_onboarding_modal_overlay, global_search_modal_overlay, usage_quota_modal_overlay,
        },
        roster::RosterSelection,
        settings::SettingsCenterCallbacks,
        theme::FrostTheme,
    },
};

fn dispatch_wave4(
    _snapshot: Signal<RuntimeSnapshot>,
    bridge: &Arc<RuntimeBridge>,
    cmd: AppCommand,
) {
    bridge.send_worker_command(cmd);
}

#[derive(Clone)]
pub(crate) struct SettingsDispatch(pub Rc<dyn Fn(AppCommand)>);

/// Builds the full typed callback bundle for the 11-section Settings Center.
#[allow(clippy::too_many_arguments)]
pub fn build_settings_center_callbacks(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    view_mode: Signal<ShellViewMode>,
    work_panel_open: Signal<bool>,
    archive_expanded: Signal<bool>,
    bridge: Arc<RuntimeBridge>,
) -> SettingsCenterCallbacks {
    let commands = bridge.clone();
    provide_context(SettingsDispatch(Rc::new(move |cmd| {
        commands.send_worker_command(cmd)
    })));
    let b_locale = bridge.clone();
    let b_save = bridge.clone();
    let b_def_rt = bridge.clone();
    let b_probe_rt = bridge.clone();
    let b_inst_rt = bridge.clone();
    let b_rel_rt = bridge.clone();
    let b_save_prov = bridge.clone();
    let b_rm_prov = bridge.clone();
    let b_test_prov = bridge.clone();
    let b_add_model = bridge.clone();
    let b_rm_model = bridge.clone();
    let b_def_model = bridge.clone();
    let b_fetch_models = bridge.clone();
    let b_oauth_start = bridge.clone();
    let b_oauth_sub = bridge.clone();
    let b_oauth_can = bridge.clone();
    let b_budget = bridge.clone();
    let b_routing = bridge.clone();
    let b_currency = bridge.clone();
    let b_cu = bridge.clone();
    let b_hk = bridge.clone();
    let b_stop = bridge.clone();
    let b_vault = bridge.clone();
    let b_remote = bridge.clone();
    let b_pair = bridge.clone();
    let b_revoke_dev = bridge.clone();
    let b_upd_ch = bridge.clone();
    let auto = bridge.clone();
    let b_upd_chk = bridge.clone();
    let b_upd_dl = bridge.clone();
    let b_upd_inst = bridge.clone();
    let b_fda = bridge.clone();
    let b_diag = bridge.clone();
    let b_theme = bridge;

    SettingsCenterCallbacks {
        on_close: Rc::new(move || {
            view_mode.set(ShellViewMode::Main);
        }),
        on_open_archive: Rc::new(move || {
            view_mode.set(ShellViewMode::Main);
            work_panel_open.set(true);
            archive_expanded.set(true);
        }),
        on_set_theme: Rc::new(move |next_theme: FrostTheme| {
            theme.set(next_theme);
            b_theme.send_worker_command(AppCommand::SetTheme(next_theme));
        }),
        on_set_locale: Rc::new(move |locale: String| {
            dispatch_wave4(snapshot, &b_locale, AppCommand::SetLocale(locale));
        }),
        on_save_settings: Rc::new(move |next: FullSettingsState| {
            dispatch_wave4(snapshot, &b_save, AppCommand::SaveFullSettings(next));
        }),
        on_set_default_runtime: Rc::new(move |instance_id: String| {
            dispatch_wave4(
                snapshot,
                &b_def_rt,
                AppCommand::SetDefaultRuntimeInstance(instance_id),
            );
        }),
        on_probe_runtime: Rc::new(move |_kind: String| {
            b_probe_rt.send_worker_command(AppCommand::HydrateWave4Domains);
        }),
        on_install_runtime: Rc::new(move |manifest_id: String| {
            dispatch_wave4(
                snapshot,
                &b_inst_rt,
                AppCommand::InstallManagedRuntime { manifest_id },
            );
        }),
        on_release_runtime_pool: Rc::new(move || {
            dispatch_wave4(snapshot, &b_rel_rt, AppCommand::ReleaseIdleRuntimePool);
        }),
        on_save_provider: Rc::new(move |prov: LlmProviderRecord| {
            dispatch_wave4(snapshot, &b_save_prov, AppCommand::SaveProvider(prov));
        }),
        on_remove_provider: Rc::new(move |pid: String| {
            dispatch_wave4(snapshot, &b_rm_prov, AppCommand::RemoveProvider(pid));
        }),
        on_test_provider: Rc::new(move |pid: String| {
            dispatch_wave4(snapshot, &b_test_prov, AppCommand::TestProvider(pid));
        }),
        on_add_provider_model: Rc::new(
            move |group_id: String, model: String, label: Option<String>| {
                dispatch_wave4(
                    snapshot,
                    &b_add_model,
                    AppCommand::AddProviderModel {
                        group_id,
                        model,
                        label,
                    },
                );
            },
        ),
        on_remove_provider_model: Rc::new(move |provider_id: String, group_id: String| {
            dispatch_wave4(
                snapshot,
                &b_rm_model,
                AppCommand::RemoveProviderModel {
                    provider_id,
                    group_id,
                },
            );
        }),
        on_set_default_provider_model: Rc::new(move |provider_id: String, group_id: String| {
            dispatch_wave4(
                snapshot,
                &b_def_model,
                AppCommand::SetDefaultProviderModel {
                    provider_id,
                    group_id,
                },
            );
        }),
        on_fetch_provider_models: Rc::new(move |provider_id: String, group_id: String| {
            dispatch_wave4(
                snapshot,
                &b_fetch_models,
                AppCommand::FetchProviderModels {
                    provider_id,
                    group_id,
                },
            );
        }),
        on_start_oauth: Rc::new(move |pid: String, flow: String| {
            dispatch_wave4(
                snapshot,
                &b_oauth_start,
                AppCommand::StartOAuthFlow {
                    domain: "llm".to_owned(),
                    target_id: pid,
                    flow,
                },
            );
        }),
        on_submit_oauth_code: Rc::new(move |session_id: String, code: String| {
            dispatch_wave4(
                snapshot,
                &b_oauth_sub,
                AppCommand::SubmitOAuthCode { session_id, code },
            );
        }),
        on_cancel_oauth: Rc::new(move |session_id: Option<String>| {
            dispatch_wave4(
                snapshot,
                &b_oauth_can,
                AppCommand::CancelOAuthFlow { session_id },
            );
        }),
        on_save_budget: Rc::new(
            move |provider_id: String,
                  monthly_limit: String,
                  currency: String,
                  calibration_note: Option<String>| {
                dispatch_wave4(
                    snapshot,
                    &b_budget,
                    AppCommand::SaveChannelBudget {
                        provider_id,
                        monthly_limit,
                        currency,
                        calibration_note,
                    },
                );
            },
        ),
        on_update_routing: Rc::new(move |slot_id: String, binding: RuntimeBinding| {
            dispatch_wave4(
                snapshot,
                &b_routing,
                AppCommand::UpdateModelRouting { slot_id, binding },
            );
        }),
        on_set_usage_currency: Rc::new(move |currency: String| {
            dispatch_wave4(
                snapshot,
                &b_currency,
                AppCommand::SetUsageCurrency(currency),
            );
        }),
        on_toggle_computer_use: Rc::new(move |enabled: bool| {
            dispatch_wave4(snapshot, &b_cu, AppCommand::SetComputerUseEnabled(enabled));
        }),
        on_set_emergency_hotkey: Rc::new(move |hotkey: String| {
            dispatch_wave4(snapshot, &b_hk, AppCommand::SetEmergencyStopHotkey(hotkey));
        }),
        on_trigger_emergency_stop: Rc::new(move || {
            dispatch_wave4(
                snapshot,
                &b_stop,
                AppCommand::TriggerComputerUseEmergencyStop,
            );
        }),
        on_revoke_vault_rule: Rc::new(move |rule_id: String| {
            dispatch_wave4(snapshot, &b_vault, AppCommand::RevokeVaultRule(rule_id));
        }),
        on_update_remote: Rc::new(
            move |enabled: bool,
                  lan_discovery_enabled: bool,
                  relay_enabled: bool,
                  relay_url: String| {
                dispatch_wave4(
                    snapshot,
                    &b_remote,
                    AppCommand::SetRemoteAccessConfig {
                        enabled,
                        lan_discovery_enabled,
                        relay_enabled,
                        relay_url,
                    },
                );
            },
        ),
        on_create_pairing: Rc::new(move || {
            dispatch_wave4(snapshot, &b_pair, AppCommand::CreateRemotePairing);
        }),
        on_revoke_remote_device: Rc::new(move |device_id: String| {
            dispatch_wave4(
                snapshot,
                &b_revoke_dev,
                AppCommand::RevokeRemoteDevice(device_id),
            );
        }),
        on_set_update_channel: Rc::new(move |channel: UpdateChannelPreference| {
            dispatch_wave4(snapshot, &b_upd_ch, AppCommand::SetUpdateChannel(channel));
        }),
        on_auto_check: Rc::new(move |enabled| {
            auto.send_worker_command(AppCommand::SetUpdateAutoCheck(enabled))
        }),
        on_check_updates: Rc::new(move || {
            dispatch_wave4(snapshot, &b_upd_chk, AppCommand::CheckForUpdates);
        }),
        on_download_update: Rc::new(move |force_full: bool| {
            dispatch_wave4(
                snapshot,
                &b_upd_dl,
                AppCommand::StartUpdateDownload { force_full },
            );
        }),
        on_install_and_restart: Rc::new(move || {
            b_upd_inst.send_worker_command(AppCommand::InstallUpdateAndRestart);
        }),
        on_fda_action: Rc::new(move |action: FdaGuideAction| match action {
            FdaGuideAction::OpenSystemSettings => {
                let _ = crate::platform::permissions::open_fda_system_settings();
            }
            FdaGuideAction::RevealAppInFinder => {
                let path =
                    snapshot.with_untracked(|s| s.os_permissions.drag_target.app_path.clone());
                if !path.trim().is_empty() {
                    let _ = crate::platform::editors::reveal_in_file_manager(&path);
                }
            }
            FdaGuideAction::RecheckPermissions => {
                super::refresh_permissions(b_fda.clone());
            }
            FdaGuideAction::TogglePopup => {
                b_fda.send_ui_command(AppCommand::SetFdaGuideOpen(true));
            }
            FdaGuideAction::Dismiss => {
                b_fda.send_ui_command(AppCommand::SetFdaGuideOpen(false));
            }
        }),
        on_export_diagnostics: Rc::new(move || {
            dispatch_wave4(snapshot, &b_diag, AppCommand::ExportRedactedDiagnostics);
        }),
    }
}

/// Signal bundle for all Wave 4 overlays mounted over the main desktop shell.
#[derive(Clone, Copy)]
pub struct Wave4OverlaySignals {
    pub drawer_motion: super::surface_motion::Presence,
    pub search_motion: super::surface_motion::Presence,
    pub view_mode: Signal<ShellViewMode>,
    pub settings_section: Signal<SettingsSection>,
    pub settings_locate_git: Signal<bool>,
    pub bot_drawer_open: Signal<bool>,
    pub bot_drawer_tab: Signal<BotDrawerTab>,
    pub usage_modal_open: Signal<bool>,
    pub search_modal_open: Signal<bool>,
    pub onboarding_open: Signal<bool>,
    pub automations_open: Signal<bool>,
    pub capabilities_open: Signal<bool>,
    pub capabilities_tab: Signal<CapabilityWorkbenchTab>,
}

/// Renders all active Wave 4 overlays (`BotSettingsDrawer`, `UsageQuotaModal`, `Cmd+K`
/// Search Palette, `BotOnboarding`, `AutomationCenter`, `CapabilityWorkbench`).
#[allow(clippy::too_many_arguments)]
pub fn wave4_overlays_layer(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selection: Signal<Option<RosterSelection>>,
    right_route: Signal<RightPanelRoute>,
    work_panel_open: Signal<bool>,
    signals: Wave4OverlaySignals,
    airspace: OverlayAirspaceCoordinator,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let refresh = bridge.clone();
    effect(move || {
        if signals.view_mode.get() == ShellViewMode::SettingsCenter {
            let _section = signals.settings_section.get();
            refresh.send_worker_command(AppCommand::RefreshSettingsIfStale);
        }
    });
    let memory_bridge = bridge.clone();
    effect(move || {
        if signals.bot_drawer_open.get() {
            let ws = match selection.get() {
                Some(RosterSelection::Bot(ws)) => Some(ws),
                _ => snapshot
                    .get_untracked()
                    .bots
                    .first()
                    .map(|b| b.workspace_id.clone()),
            };
            if let Some(ws) = ws {
                memory_bridge.send_worker_command(AppCommand::LoadBotMemory(ws));
            }
        }
    });
    let b_drawer = bridge.clone();
    let drawer_motion = signals.drawer_motion;
    let bot_drawer_layer = when(
        move || drawer_motion.mounted.get(),
        move || {
            let snap = snapshot.get();
            let loc = Locale::from_code(&snap.locale);
            let sel = selection.get();
            let bot_opt = match sel {
                Some(RosterSelection::Bot(ref ws)) => snap
                    .bots
                    .iter()
                    .find(|b| b.workspace_id == *ws)
                    .or_else(|| snap.bots.first()),
                _ => snap.bots.first(),
            }
            .cloned();
            let Some(bot) = bot_opt else {
                return view().into_element();
            };
            let ws_id = bot.workspace_id.clone();
            let custom_url = snap.custom_avatars.get(&ws_id).cloned();
            let access = snap
                .access_policies
                .get(&ws_id)
                .copied()
                .unwrap_or_default();
            let mem = snap
                .bot_memories
                .get(&ws_id)
                .cloned()
                .unwrap_or_else(|| BotMemoryState {
                    global_memory_enabled: true,
                    project_memory_enabled: true,
                    ..BotMemoryState::default()
                });
            let proj = snap.projections.get(&ws_id).cloned();

            let b_prof = b_drawer.clone();
            let ws_prof = ws_id.clone();
            let b_rt = b_drawer.clone();
            let ws_rt = ws_id.clone();
            let b_acc = b_drawer.clone();
            let ws_acc = ws_id.clone();
            let b_mem = b_drawer.clone();
            let ws_mem = ws_id.clone();
            let b_cand = b_drawer.clone();
            let ws_cand = ws_id.clone();
            let b_rule = b_drawer.clone();
            let b_newc = b_drawer.clone();
            let ws_newc = ws_id.clone();

            bot_settings_drawer_overlay(
                drawer_motion,
                theme,
                loc,
                bot,
                custom_url,
                snap.runtime_catalog,
                access,
                mem,
                snap.security_state.approval_rules,
                proj,
                signals.bot_drawer_tab.get_untracked(),
                airspace,
                BotDrawerCallbacks {
                    on_close: Rc::new(move || signals.bot_drawer_open.set(false)),
                    on_save_profile: Rc::new(
                        move |name: String,
                              role: String,
                              avatar: BotAvatarModel,
                              custom_img: Option<String>| {
                            dispatch_wave4(
                                snapshot,
                                &b_prof,
                                AppCommand::UpdateBotProfile {
                                    workspace_id: ws_prof.clone(),
                                    display_name: Some(name),
                                    role: Some(role),
                                    avatar: Some(avatar),
                                    custom_avatar_data_url: Some(custom_img),
                                    runtime_binding: None,
                                },
                            );
                        },
                    ),
                    on_switch_runtime: Rc::new(move |binding: RuntimeBinding| {
                        snapshot.update(|s| {
                            if let Some(b) = s.bots.iter_mut().find(|b| b.workspace_id == ws_rt) {
                                b.active_runtime_binding = Some(binding.clone());
                            }
                        });
                        b_rt.send_worker_command(AppCommand::SwitchConversationRuntime {
                            workspace_id: ws_rt.clone(),
                            conversation_id: None,
                            binding,
                        });
                    }),
                    on_set_access: Rc::new(move |level: WorkspaceAccessLevel| {
                        snapshot.update(|s| {
                            s.access_policies.insert(ws_acc.clone(), level);
                        });
                        b_acc.send_worker_command(AppCommand::SetAccessLevel {
                            workspace_id: ws_acc.clone(),
                            level,
                        });
                    }),
                    on_set_memory_switches: Rc::new(
                        move |global_enabled: bool, project_enabled: bool| {
                            dispatch_wave4(
                                snapshot,
                                &b_mem,
                                AppCommand::SetBotMemorySwitches {
                                    workspace_id: ws_mem.clone(),
                                    global_enabled,
                                    project_enabled,
                                },
                            );
                        },
                    ),
                    on_resolve_candidate: Rc::new(move |candidate_id: String, approve: bool| {
                        dispatch_wave4(
                            snapshot,
                            &b_cand,
                            AppCommand::ResolveBotMemoryCandidate {
                                workspace_id: ws_cand.clone(),
                                candidate_id,
                                approve,
                            },
                        );
                    }),
                    on_revoke_rule: Rc::new(move |rule_id: String| {
                        dispatch_wave4(snapshot, &b_rule, AppCommand::RevokeVaultRule(rule_id));
                    }),
                    on_new_conversation: Rc::new(move || {
                        b_newc.send_worker_command(AppCommand::NewBotConversation(ws_newc.clone()));
                        signals.bot_drawer_open.set(false);
                    }),
                },
            )
        },
    );

    let b_usage = bridge.clone();
    let usage_layer = when(
        move || signals.usage_modal_open.get(),
        move || {
            let snap = snapshot.get();
            let zh = Locale::from_code(&snap.locale).is_zh();
            let b_cur = b_usage.clone();
            usage_quota_modal_overlay(
                theme,
                zh,
                snap.usage_state,
                UsageModalCallbacks {
                    on_close: Rc::new(move || signals.usage_modal_open.set(false)),
                    on_open_full_settings: Rc::new(move || {
                        signals.usage_modal_open.set(false);
                        signals.settings_section.set(SettingsSection::Usage);
                        signals.view_mode.set(ShellViewMode::SettingsCenter);
                    }),
                    on_set_currency: Rc::new(move |cur: String| {
                        dispatch_wave4(snapshot, &b_cur, AppCommand::SetUsageCurrency(cur));
                    }),
                },
            )
        },
    );

    let b_search = bridge.clone();
    let search_motion = signals.search_motion;
    let search_layer = when(
        move || search_motion.mounted.get(),
        move || {
            let b_jump = b_search.clone();
            global_search_modal_overlay(
                search_motion,
                theme,
                snapshot,
                Rc::new(move |action: SearchJumpAction| match action {
                    SearchJumpAction::Bot(ws_id) => {
                        selection.set(Some(RosterSelection::Bot(ws_id.clone())));
                        b_jump.send_worker_command(AppCommand::RequestProjection(ws_id));
                    }
                    SearchJumpAction::Group(gid) => {
                        selection.set(Some(RosterSelection::Group(gid.clone())));
                        b_jump.send_worker_command(AppCommand::RequestGroupWindow {
                            group_chat_id: gid,
                            before_cursor: None,
                        });
                    }
                    SearchJumpAction::Matter {
                        workspace_id,
                        matter_id,
                    } => {
                        selection.set(Some(RosterSelection::Bot(workspace_id.clone())));
                        right_route.set(RightPanelRoute::MatterDetail(matter_id.clone()));
                        work_panel_open.set(true);
                        b_jump.send_worker_command(AppCommand::LoadMatterDetail {
                            workspace_id,
                            matter_id,
                        });
                    }
                    SearchJumpAction::Settings {
                        section,
                        locate_git,
                    } => {
                        signals.settings_locate_git.set(locate_git);
                        signals.settings_section.set(section);
                        signals.view_mode.set(ShellViewMode::SettingsCenter);
                    }
                }),
                Rc::new(move || signals.search_modal_open.set(false)),
            )
        },
    );

    let b_onboard = bridge.clone();
    let onboarding_layer = when(
        move || signals.onboarding_open.get(),
        move || {
            let snap = snapshot.get();
            let zh = Locale::from_code(&snap.locale).is_zh();
            let b_create = b_onboard.clone();
            bot_onboarding_modal_overlay(
                theme,
                zh,
                snap.providers,
                OnboardingCallbacks {
                    on_close: Rc::new(move || signals.onboarding_open.set(false)),
                    on_open_providers: Rc::new(move || {
                        signals.onboarding_open.set(false);
                        signals.settings_section.set(SettingsSection::Providers);
                        signals.view_mode.set(ShellViewMode::SettingsCenter);
                    }),
                    on_create_bot: Rc::new(
                        move |display_name: String,
                              folder_path: Option<String>,
                              avatar: BotAvatarModel| {
                            dispatch_wave4(
                                snapshot,
                                &b_create,
                                AppCommand::CreateOnboardingBot {
                                    display_name,
                                    folder_path,
                                    avatar,
                                },
                            );
                            if let Some(last_ws) = snapshot
                                .with_untracked(|s| s.bots.last().map(|b| b.workspace_id.clone()))
                            {
                                selection.set(Some(RosterSelection::Bot(last_ws)));
                            }
                            signals.onboarding_open.set(false);
                        },
                    ),
                },
            )
        },
    );

    let b_auto = bridge.clone();
    let automations_layer = when(
        move || signals.automations_open.get(),
        move || {
            let snap = snapshot.get();
            let zh = Locale::from_code(&snap.locale).is_zh();
            let b_cr = b_auto.clone();
            let b_pa = b_auto.clone();
            let b_rn = b_auto.clone();
            let b_pr = b_auto.clone();
            automation_center_overlay(
                theme,
                zh,
                snap.automations,
                snap.bots,
                AutomationCallbacks {
                    on_close: Rc::new(move || signals.automations_open.set(false)),
                    on_create: Rc::new(move |item: AutomationRoutineItem| {
                        dispatch_wave4(snapshot, &b_cr, AppCommand::CreateAutomation(item));
                    }),
                    on_toggle_paused: Rc::new(move |routine_id: String, paused: bool| {
                        dispatch_wave4(
                            snapshot,
                            &b_pa,
                            AppCommand::ToggleAutomationPaused { routine_id, paused },
                        );
                    }),
                    on_run_now: Rc::new(move |routine_id: String| {
                        dispatch_wave4(snapshot, &b_rn, AppCommand::RunAutomationNow(routine_id));
                    }),
                    on_decide_proposal: Rc::new(move |proposal_id: String, approve: bool| {
                        dispatch_wave4(
                            snapshot,
                            &b_pr,
                            AppCommand::DecideAutomationProposal {
                                proposal_id,
                                approve,
                            },
                        );
                    }),
                },
            )
        },
    );

    let b_cap = bridge;
    let capabilities_layer = when(
        move || signals.capabilities_open.get(),
        move || {
            let snap = snapshot.get();
            let zh = Locale::from_code(&snap.locale).is_zh();
            let b_sk = b_cap.clone();
            let b_inst = b_cap.clone();
            let b_mcp = b_cap.clone();
            let b_ref = b_cap.clone();
            let b_oa = b_cap.clone();
            let b_sub = b_cap.clone();
            let b_can = b_cap.clone();
            let b_reg = b_cap.clone();

            capability_workbench_overlay(
                theme,
                zh,
                snap.capabilities,
                snap.oauth_session,
                snap.bots,
                signals.capabilities_tab.get_untracked(),
                CapabilityCallbacks {
                    on_close: Rc::new(move || signals.capabilities_open.set(false)),
                    on_toggle_skill: Rc::new(move |skill_id: String, enabled: bool| {
                        dispatch_wave4(
                            snapshot,
                            &b_sk,
                            AppCommand::ToggleSkillEnabled { skill_id, enabled },
                        );
                    }),
                    on_install_market_skill: Rc::new(
                        move |market: String, slug: String, workspace_id: Option<String>| {
                            dispatch_wave4(
                                snapshot,
                                &b_inst,
                                AppCommand::InstallMarketSkill {
                                    market,
                                    slug,
                                    workspace_id,
                                },
                            );
                        },
                    ),
                    on_toggle_mcp: Rc::new(move |server_id: String, enabled: bool| {
                        dispatch_wave4(
                            snapshot,
                            &b_mcp,
                            AppCommand::ToggleMcpServerEnabled { server_id, enabled },
                        );
                    }),
                    on_refresh_mcp: Rc::new(move |server_id: String| {
                        dispatch_wave4(snapshot, &b_ref, AppCommand::RefreshMcpServer(server_id));
                    }),
                    on_start_mcp_oauth: Rc::new(move |server_id: String| {
                        dispatch_wave4(
                            snapshot,
                            &b_oa,
                            AppCommand::StartOAuthFlow {
                                domain: "mcp".to_owned(),
                                target_id: server_id,
                                flow: "pkce".to_owned(),
                            },
                        );
                    }),
                    on_submit_oauth_code: Rc::new(move |session_id: String, code: String| {
                        dispatch_wave4(
                            snapshot,
                            &b_sub,
                            AppCommand::SubmitOAuthCode { session_id, code },
                        );
                    }),
                    on_cancel_oauth: Rc::new(move |session_id: Option<String>| {
                        dispatch_wave4(
                            snapshot,
                            &b_can,
                            AppCommand::CancelOAuthFlow { session_id },
                        );
                    }),
                    on_register_mcp: Rc::new(move |record: McpServerRecord| {
                        dispatch_wave4(snapshot, &b_reg, AppCommand::RegisterMcpServer(record));
                    }),
                },
            )
        },
    );

    view()
        .child(bot_drawer_layer)
        .child(usage_layer)
        .child(search_layer)
        .child(onboarding_layer)
        .child(automations_layer)
        .child(capabilities_layer)
}
