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
        LlmProviderRecord, McpServerRecord, RuntimeBinding, SettingsSection,
        UpdateChannelPreference,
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
#[derive(Clone, Copy)]
pub(crate) struct SurfaceState(pub Signal<RuntimeSnapshot>);
pub(crate) fn feedback(theme: Signal<FrostTheme>, zh: bool) -> impl IntoElement {
    let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let state = use_context::<SurfaceState>();
    let opened = std::time::Instant::now();
    let message = computed(move || {
        if let Some(msg) = fields.and_then(|f| f.error.get()) {
            return Some((true, msg));
        }
        let saved = state.and_then(|s| s.0.with(|s| s.settings_saved));
        if state
            .and_then(|s| s.0.with(|s| s.automation_accepted))
            .is_some_and(|t| t >= opened && Some(t) > saved)
        {
            return Some((
                false,
                if zh {
                    "已接收运行请求，可在运行记录查看进度。"
                } else {
                    "Run requested. Check Runs for progress."
                }
                .to_owned(),
            ));
        }
        saved
            .filter(|t| *t >= opened)
            .map(|_| (false, if zh { "已保存" } else { "Saved" }.to_owned()))
    });
    let last = signal(message.get_untracked());
    effect(move || {
        if let Some(msg) = message.get() {
            last.set(Some(msg));
        }
    });
    let toast =
        super::motion::Presence::panel(move || message.get().is_some(), false, 4., 150., 150.);
    dynamic(move || {
        if !toast.mounted.get() {
            return view();
        }
        let p = theme.get().palette();
        let (error, msg) = last.get().unwrap_or_default();
        let v = if error {
            view()
                .w_full()
                .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                .p(px(8.))
                .bg(p.paper_sunken)
        } else {
            view()
        };
        toast.bind(
            v.child(
                text(msg)
                    .text_color(if error {
                        p.state_danger
                    } else {
                        p.graphite_soft
                    })
                    .text_size(px(12.)),
            ),
        )
    })
}

/// Builds the full typed callback bundle for the 10-section Settings Center.
#[allow(clippy::too_many_arguments)]
pub fn build_settings_center_callbacks(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    view_mode: Signal<ShellViewMode>,
    work_panel_open: Signal<bool>,
    archive_expanded: Signal<bool>,
    bridge: Arc<RuntimeBridge>,
) -> SettingsCenterCallbacks {
    let appearance = use_context::<super::appearance::Selection>();
    let commands = bridge.clone();
    provide_context(SettingsDispatch(Rc::new(move |cmd| {
        commands.send_worker_command(cmd)
    })));
    let b_close = bridge.clone();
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
    let b_onboarding = bridge.clone();
    let b_sync_quotas = bridge.clone();
    let guide = use_context::<super::fda_guide::Guide>().unwrap_or_else(|| {
        super::fda_guide::Guide::new(signal(false), bridge.is_embedded_capture())
    });
    let b_diag = bridge.clone();

    SettingsCenterCallbacks {
        on_close: Rc::new(move || {
            b_close.update_snapshot(crate::state_wave4::edits::clear_abandoned_failures);
            view_mode.set(ShellViewMode::Main);
        }),
        on_open_archive: Rc::new(move || {
            view_mode.set(ShellViewMode::Main);
            work_panel_open.set(true);
            archive_expanded.set(true);
        }),
        on_open_onboarding: Rc::new(move || {
            b_onboarding.send_worker_command(AppCommand::OpenOnboardingWizard {
                return_mode: ShellViewMode::SettingsCenter,
            });
        }),
        on_toggle_sync_quotas: Rc::new(move |enabled: bool| {
            b_sync_quotas.send_worker_command(AppCommand::SetSyncRuntimeQuotas(enabled));
        }),
        on_set_theme: Rc::new(move |mode| {
            if let Some(a) = appearance {
                let _ = a.select(mode);
            } else {
                theme.set(super::appearance::resolve(
                    mode,
                    crate::platform::system_dark(dark()),
                ));
            }
        }),
        on_set_locale: Rc::new(move |locale: String| {
            b_locale.choose_locale(locale.clone());
            // The shell keys settings on display_locale. Publish in this input
            // event, before the asynchronous settings writer is polled.
            snapshot.update(|s| {
                s.locale = locale.clone();
                s.settings_state.locale = locale;
            });
        }),
        on_save_settings: Rc::new(move |mut edit| {
            let seq = appearance.map_or(0, |a| a.seq());
            b_save.update_snapshot(|s| crate::state_wave4::edits::register_intent(s, &mut edit));
            dispatch_wave4(
                snapshot,
                &b_save,
                AppCommand::SavePreferencesAt { seq, edit },
            );
        }),
        on_set_default_runtime: Rc::new(move |instance_id: String| {
            dispatch_wave4(
                snapshot,
                &b_def_rt,
                AppCommand::SetDefaultRuntimeInstance(instance_id),
            );
        }),
        on_probe_runtime: Rc::new(move |id: String| {
            b_probe_rt.send_worker_command(if id.is_empty() {
                AppCommand::HydrateWave4Domains
            } else {
                AppCommand::ProbeInstance(id)
            });
        }),
        on_install_runtime: Rc::new(move |manifest_id: String, instance_id, revision| {
            dispatch_wave4(
                snapshot,
                &b_inst_rt,
                AppCommand::InstallManagedRuntime {
                    manifest_id,
                    instance_id,
                    revision,
                },
            );
        }),
        on_release_runtime_pool: Rc::new(move || {
            dispatch_wave4(snapshot, &b_rel_rt, AppCommand::ReleaseIdleRuntimePool);
        }),
        on_save_provider: Rc::new(move |prov: LlmProviderRecord, original| {
            dispatch_wave4(
                snapshot,
                &b_save_prov,
                AppCommand::SaveProvider(Box::new(prov), original),
            );
        }),
        on_remove_provider: Rc::new(move |pid| {
            dispatch_wave4(snapshot, &b_rm_prov, AppCommand::RemoveProvider(pid));
        }),
        on_test_provider: Rc::new(move |pid: String| {
            dispatch_wave4(snapshot, &b_test_prov, AppCommand::TestProvider(pid));
        }),
        on_add_provider_model: Rc::new(move |edit, model: String, label: Option<String>| {
            dispatch_wave4(
                snapshot,
                &b_add_model,
                AppCommand::AddProviderModel { edit, model, label },
            );
        }),
        on_remove_provider_model: Rc::new(move |provider_id: String, edit| {
            dispatch_wave4(
                snapshot,
                &b_rm_model,
                AppCommand::RemoveProviderModel { provider_id, edit },
            );
        }),
        on_set_default_provider_model: Rc::new(
            move |provider_id: String, group_id: String, expected, source| {
                dispatch_wave4(
                    snapshot,
                    &b_def_model,
                    AppCommand::SetDefaultProviderModel {
                        source,
                        expected,
                        provider_id,
                        group_id,
                    },
                );
            },
        ),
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
        on_start_oauth: Rc::new(move |provider_id, group_id, expected, source| {
            dispatch_wave4(
                snapshot,
                &b_oauth_start,
                AppCommand::ReloginSubscription {
                    source,
                    provider_id,
                    group_id,
                    expected,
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
                  calibration_note: Option<String>,
                  edit| {
                dispatch_wave4(
                    snapshot,
                    &b_budget,
                    AppCommand::SaveChannelBudget {
                        edit,
                        provider_id,
                        monthly_limit,
                        currency,
                        calibration_note,
                    },
                );
            },
        ),
        on_update_routing: Rc::new(move |slot_id: String, binding: RuntimeBinding, expected| {
            dispatch_wave4(
                snapshot,
                &b_routing,
                AppCommand::UpdateModelRouting {
                    slot_id,
                    binding,
                    expected,
                },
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
        on_fda_action: Rc::new(move |action: FdaGuideAction| guide.dispatch(&b_fda, action)),
        on_export_diagnostics: Rc::new(move || {
            dispatch_wave4(snapshot, &b_diag, AppCommand::ExportRedactedDiagnostics);
        }),
    }
}

/// Signal bundle for all Wave 4 overlays mounted over the main desktop shell.
#[derive(Clone, Copy)]
pub struct Wave4OverlaySignals {
    pub drawer_motion: super::motion::Presence,
    pub search_motion: super::motion::Presence,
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

/// Keep the drawer above the snapshot-driven main row. Only a new bot or
/// locale replaces its body. Settings replies must preserve the local draft.
pub(super) fn bot_drawer_layer(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selection: Signal<Option<RosterSelection>>,
    signals: Wave4OverlaySignals,
    airspace: OverlayAirspaceCoordinator,
    bridge: Arc<RuntimeBridge>,
) -> impl IntoElement {
    let memory_bridge = bridge.clone();
    let roster_snapshot =
        use_context::<crate::ui::runtime_fields::RuntimeFields>().map_or(snapshot, |f| f.live);
    let owner = computed(move || {
        if !signals.bot_drawer_open.get() {
            return None;
        }
        let selected = selection.get();
        roster_snapshot.with(|s| {
            let bot = match &selected {
                Some(RosterSelection::Bot(ws)) => s.bots.iter().find(|b| &b.workspace_id == ws),
                _ => s.bots.first(),
            }?;
            Some((
                bot.workspace_id.clone(),
                bot.bot_id.clone(),
                bot.profile.registration_id.clone(),
                s.generation,
                s.connected,
                s.runtime_directory.revision,
            ))
        })
    });
    effect(move || {
        if let Some((ws, _, _, _, true, _)) = owner.get() {
            memory_bridge.send_worker_command(AppCommand::ReadAccess(ws.clone()));
            memory_bridge.send_worker_command(AppCommand::BotRoster(ws.clone(), None));
            memory_bridge.send_worker_command(AppCommand::LoadBotMemory(ws));
        }
    });
    let b_drawer = bridge.clone();
    let drawer_motion = signals.drawer_motion;
    let identity = computed(move || {
        let id = match selection.get() {
            Some(RosterSelection::Bot(ws)) => Some(ws),
            _ => None,
        };
        snapshot.with(|s| {
            (
                id.or_else(|| s.bots.first().map(|b| b.workspace_id.clone())),
                s.locale.clone(),
            )
        })
    });
    let tab = signal(0usize);
    effect(move || {
        if signals.bot_drawer_open.get() {
            let _ = selection.get();
            tab.set(signals.bot_drawer_tab.get().to_index());
        }
    });
    dynamic(move || {
        if !drawer_motion.mounted.get() || signals.view_mode.get() != ShellViewMode::Main {
            return view().into_element();
        }
        let (id, code) = identity.get();
        let b_drawer = b_drawer.clone();
        nsh_core::element::untracked(move || {
            let snap = snapshot.get_untracked();
            let loc = Locale::from_code(&code);
            let bot_opt = snap
                .bots
                .iter()
                .find(|b| Some(&b.workspace_id) == id.as_ref())
                .cloned();
            let Some(bot) = bot_opt else {
                return view().into_element();
            };
            let ws_id = bot.workspace_id.clone();
            let custom_url = snap.custom_avatars.get(&ws_id).cloned();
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
            let conv_rt = snapshot.with_untracked(|s| s.main_runtime_conversation_id(&ws_rt));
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
                mem,
                snap.security_state.approval_rules,
                proj,
                tab,
                airspace,
                BotDrawerCallbacks {
                    on_close: Rc::new(move || signals.bot_drawer_open.set(false)),
                    on_save_profile: Rc::new(
                        move |name,
                              avatar: Option<BotAvatarModel>,
                              custom_img: Option<String>,
                              edit| {
                            dispatch_wave4(
                                snapshot,
                                &b_prof,
                                AppCommand::UpdateBotProfile {
                                    workspace_id: ws_prof.clone(),
                                    display_name: name,
                                    avatar,
                                    edit,
                                    avatar_source_path: custom_img,
                                    runtime_binding: None,
                                },
                            );
                        },
                    ),
                    on_instructions: Rc::new(move || {
                        signals.bot_drawer_open.set(false);
                        signals.settings_section.set(SettingsSection::Instructions);
                        signals.view_mode.set(ShellViewMode::SettingsCenter)
                    }),
                    on_tools: Rc::new(move |auto| {
                        signals.bot_drawer_open.set(false);
                        if auto {
                            signals.automations_open.set(true)
                        } else {
                            signals.capabilities_open.set(true)
                        }
                    }),
                    on_switch_runtime: Rc::new(move |binding: RuntimeBinding, selection| {
                        b_rt.send_worker_command(AppCommand::SwitchConversationRuntime {
                            selection,
                            workspace_id: ws_rt.clone(),
                            conversation_id: conv_rt.clone(),
                            binding,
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
        })
    })
}

/// Renders the other Wave 4 overlays (`UsageQuotaModal`, `Cmd+K`
/// Search Palette, `BotOnboarding`, `AutomationCenter`, `CapabilityWorkbench`).
#[allow(clippy::too_many_arguments)]
pub fn wave4_overlays_layer(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    selection: Signal<Option<RosterSelection>>,
    right_route: Signal<RightPanelRoute>,
    work_panel_open: Signal<bool>,
    signals: Wave4OverlaySignals,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let tasks = bridge.clone();
    effect(move || {
        if signals.automations_open.get() {
            tasks.send_worker_command(AppCommand::RefreshAutomations)
        }
    });
    let tools = bridge.clone();
    effect(move || {
        if signals.capabilities_open.get() {
            tools.send_worker_command(AppCommand::RefreshCapabilities)
        }
    });
    let locate = use_context::<super::navigation::Locate>();
    let b_search = bridge.clone();
    let search_motion = signals.search_motion;
    let task_slot = use_context::<super::shell::TaskWorkspaceSlot>();
    let search_layer = when(
        move || search_motion.mounted.get(),
        move || {
            let b_jump = b_search.clone();
            global_search_modal_overlay(
                search_motion,
                theme,
                snapshot,
                Rc::new(move |action: SearchJumpAction| {
                    if let Some(slot) = task_slot {
                        slot.0.set(None);
                    }
                    match action {
                        SearchJumpAction::Message(ws, id) => {
                            if let Some(target) = locate {
                                target.0.set(Some((ws.clone(), id)));
                            }
                            signals.view_mode.set(ShellViewMode::Main);
                            right_route.set(RightPanelRoute::Overview);
                            selection.set(Some(RosterSelection::Bot(ws)));
                        }
                        SearchJumpAction::Bot(ws_id) => {
                            selection.set(Some(RosterSelection::Bot(ws_id.clone())));
                            signals.view_mode.set(ShellViewMode::Main);
                            right_route.set(RightPanelRoute::Overview);
                            b_jump
                                .send_worker_command(AppCommand::RequestProjection(ws_id.clone()));
                            b_jump.send_worker_command(AppCommand::RequestConversation {
                                workspace_id: ws_id,
                                before: None,
                            });
                        }
                        SearchJumpAction::Group(gid) => {
                            signals.view_mode.set(ShellViewMode::Main);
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
                            signals.view_mode.set(ShellViewMode::Main);
                            b_jump.send_worker_command(AppCommand::RequestConversation {
                                workspace_id: workspace_id.clone(),
                                before: None,
                            });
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
                    }
                }),
                Rc::new(move || signals.search_modal_open.set(false)),
            )
        },
    );

    let b_onboard = bridge.clone();
    let onboarding_motion = super::motion::Presence::modal(move || signals.onboarding_open.get());
    let onboarding_layer = when(
        move || onboarding_motion.mounted.get(),
        move || {
            let snap = use_context::<super::runtime_fields::RuntimeFields>()
                .map(|f| f.live.get())
                .unwrap_or_else(|| snapshot.get());
            let zh = Locale::from_code(&snap.locale).is_zh();
            let b_create = b_onboard.clone();
            bot_onboarding_modal_overlay(
                onboarding_motion,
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
                        },
                    ),
                },
            )
        },
    );

    let b_auto = bridge.clone();
    let automations_motion = super::motion::Presence::modal(move || signals.automations_open.get());
    let automations_layer = when(
        move || automations_motion.mounted.get(),
        move || {
            let snap = use_context::<super::runtime_fields::RuntimeFields>()
                .map(|f| f.live.get())
                .unwrap_or_else(|| snapshot.get());
            let zh = Locale::from_code(&snap.locale).is_zh();
            let b_cr = b_auto.clone();
            let b_pa = b_auto.clone();
            let b_rn = b_auto.clone();
            let b_pr = b_auto.clone();
            automation_center_overlay(
                automations_motion,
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
    let capabilities_motion =
        super::motion::Presence::modal(move || signals.capabilities_open.get());
    let capabilities_layer = when(
        move || capabilities_motion.mounted.get(),
        move || {
            let snap = use_context::<super::runtime_fields::RuntimeFields>()
                .map(|f| f.live.get())
                .unwrap_or_else(|| snapshot.get());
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
                capabilities_motion,
                theme,
                zh,
                snap.capabilities,
                snap.oauth_session,
                snap.bots,
                signals.capabilities_tab.get_untracked(),
                CapabilityCallbacks {
                    on_close: Rc::new(move || signals.capabilities_open.set(false)),
                    on_toggle_skill: Rc::new(
                        move |skill_id: String, path: Option<String>, enabled: bool| {
                            dispatch_wave4(
                                snapshot,
                                &b_sk,
                                AppCommand::ToggleSkillEnabled {
                                    skill_id,
                                    path,
                                    enabled,
                                },
                            );
                        },
                    ),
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
        .child(search_layer)
        .child(onboarding_layer)
        .child(automations_layer)
        .child(capabilities_layer)
}

// Keep the modal and its presence owner outside the shell's changing layout.
// Only opening/closing should drive the scrim, scroll owner and focus lifetime.
pub(super) fn usage_overlay(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    live: Signal<RuntimeSnapshot>,
    signals: Wave4OverlaySignals,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let refresh_usage = bridge.clone();
    let directory = computed(move || {
        snapshot.with(|s| {
            (
                s.generation,
                s.runtime_directory.revision,
                s.providers
                    .iter()
                    .map(|p| (p.group_id.clone(), p.channel_id.clone()))
                    .collect::<Vec<_>>(),
            )
        })
    });
    effect(move || {
        if signals.usage_modal_open.get()
            || (signals.view_mode.get() == ShellViewMode::SettingsCenter
                && signals.settings_section.get() == SettingsSection::Usage)
        {
            let _ = directory.get();
            refresh_usage.send_worker_command(AppCommand::RefreshUsage { force: false });
        }
    });
    let b_usage = bridge.clone();
    let usage_motion = super::motion::Presence::modal(move || signals.usage_modal_open.get());
    #[cfg(test)]
    effect(move || {
        let phase = usage_motion.phase.get();
        let mut sample = QUOTA_PHASE.lock().unwrap();
        sample.0 = phase;
        if phase == super::motion::TransitionPresence::Opening {
            sample.1 += 1
        }
    });
    let usage_layer = when(
        move || usage_motion.mounted.get(),
        move || {
            let zh = snapshot.with_untracked(|s| Locale::from_code(&s.locale).is_zh());
            let reload = b_usage.clone();
            usage_quota_modal_overlay(
                usage_motion,
                theme,
                zh,
                computed(move || live.with(|s| s.usage_state.clone())),
                UsageModalCallbacks {
                    on_refresh: Rc::new(move || {
                        reload.send_worker_command(AppCommand::RefreshUsage { force: true })
                    }),
                    on_close: Rc::new(move || signals.usage_modal_open.set(false)),
                    on_open_full_settings: Rc::new(move || {
                        signals.usage_modal_open.set(false);
                        signals.settings_section.set(SettingsSection::Usage);
                        signals.view_mode.set(ShellViewMode::SettingsCenter);
                    }),
                },
            )
        },
    );

    view().child(usage_layer)
}

/// Builds the typed callback bundle connecting First-Run Onboarding to `shell.rs` & `RuntimeBridge`.
pub fn build_onboarding_view_callbacks(
    snapshot: Signal<RuntimeSnapshot>,
    view_mode: Signal<ShellViewMode>,
    settings_section: Signal<SettingsSection>,
    bridge: Arc<RuntimeBridge>,
) -> crate::ui::onboarding::OnboardingViewCallbacks {
    let b_complete = bridge.clone();
    let b_skip = bridge.clone();
    let b_probe = bridge.clone();
    let b_install = bridge.clone();
    let b_save = bridge.clone();
    let b_login = bridge.clone();
    let b_copy = bridge.clone();
    let b_connect = bridge.clone();
    let b_ollama = bridge.clone();
    let b_oauth_start = bridge.clone();
    let b_oauth_cancel = bridge.clone();
    let b_runtimes = bridge.clone();
    let b_providers = bridge.clone();
    let b_discover = bridge.clone();
    let b_batch = bridge.clone();
    let b_quotas = bridge.clone();
    let b_enable_remote = bridge.clone();
    let b_pair = bridge.clone();
    let b_refresh_pair = bridge.clone();
    let b_hydrate = bridge.clone();
    let b_notice = bridge;

    crate::ui::onboarding::OnboardingViewCallbacks {
        on_complete: Rc::new(move || {
            let return_mode = snapshot.with_untracked(|s| s.onboarding_return_mode);
            view_mode.set(return_mode);
            b_complete.send_worker_command(AppCommand::CompleteOnboarding);
        }),
        on_skip_or_back: Rc::new(move || {
            let (reentry, return_mode) =
                snapshot.with_untracked(|s| (s.onboarding_reentry, s.onboarding_return_mode));
            if reentry {
                view_mode.set(return_mode);
                b_skip.update_snapshot(|s| s.active_view_mode = return_mode);
            } else {
                view_mode.set(ShellViewMode::Main);
                b_skip.send_worker_command(AppCommand::CompleteOnboarding);
            }
        }),
        on_probe_instance: Rc::new(move |id| {
            b_probe.send_worker_command(if id.is_empty() {
                AppCommand::HydrateWave4Domains
            } else {
                AppCommand::ProbeInstance(id)
            });
        }),
        on_install_managed: Rc::new(move |manifest_id, instance_id, revision| {
            b_install.send_worker_command(AppCommand::InstallManagedRuntime {
                manifest_id,
                instance_id,
                revision,
            });
        }),
        on_save_discovered: Rc::new(move |revision, instance| {
            b_save.send_worker_command(AppCommand::SaveRuntime { revision, instance });
        }),
        on_login_runtime: Rc::new(move |id, manifest, revision, copy| {
            b_login.send_worker_command(AppCommand::LoginRuntime {
                id,
                manifest,
                revision,
                copy,
            });
        }),
        on_copy_text: Rc::new(move |text_val| {
            crate::ui::action_feedback::copy(b_copy.clone(), text_val);
        }),
        on_connect_peer_core: Rc::new(move |input| {
            b_connect.send_worker_command(AppCommand::QuickAddProviderAndVerify(input));
        }),
        on_probe_ollama: Rc::new(move || {
            b_ollama.send_worker_command(AppCommand::ProbeLocalOllama);
        }),
        on_start_oauth: Rc::new(move |target_id, flow| {
            b_oauth_start.send_worker_command(AppCommand::StartOAuthFlow {
                domain: "llm".to_owned(),
                target_id,
                flow,
            });
        }),
        on_cancel_oauth: Rc::new(move |session_id| {
            b_oauth_cancel.send_worker_command(AppCommand::CancelOAuthFlow { session_id });
        }),
        on_open_runtimes_settings: Rc::new(move || {
            settings_section.set(SettingsSection::Runtimes);
            view_mode.set(ShellViewMode::SettingsCenter);
            b_runtimes.send_worker_command(AppCommand::HydrateWave4Domains);
        }),
        on_open_providers_settings: Rc::new(move || {
            settings_section.set(SettingsSection::Providers);
            view_mode.set(ShellViewMode::SettingsCenter);
            b_providers.send_worker_command(AppCommand::HydrateWave4Domains);
        }),
        on_discover_projects: Rc::new(move || {
            b_discover.send_worker_command(AppCommand::DiscoverLocalProjects);
        }),
        on_batch_create_bots: Rc::new(move |drafts| {
            b_batch.send_worker_command(AppCommand::BatchCreateProjectBots(drafts));
        }),
        on_toggle_sync_quotas: Rc::new(move |enabled| {
            b_quotas.send_worker_command(AppCommand::SetSyncRuntimeQuotas(enabled));
        }),
        on_enable_remote_and_pair: Rc::new(move || {
            b_enable_remote.send_worker_command(AppCommand::EnableRemoteAndCreatePairing);
        }),
        on_create_pairing: Rc::new(move || {
            b_pair.send_worker_command(AppCommand::CreateRemotePairing);
        }),
        on_refresh_pairing: Rc::new(move |id, confirm| {
            b_refresh_pair.send_worker_command(AppCommand::PairingRefresh(id, confirm));
        }),
        on_retry_hydrate: Rc::new(move || {
            b_hydrate.send_worker_command(AppCommand::HydrateWave4Domains);
        }),
        on_notice: Rc::new(move |msg| {
            b_notice.push_notice(crate::ui::controls::NoticeEvent::info(msg));
        }),
    }
}

#[cfg(test)]
pub(super) static QUOTA_PHASE: std::sync::Mutex<(super::motion::TransitionPresence, usize)> =
    std::sync::Mutex::new((super::motion::TransitionPresence::Closed, 0));
