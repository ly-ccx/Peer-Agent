//! Full-width 11-section Settings Center (`224pt` left nav + 100% full-width floating
//! Frost v2 paper card, zero centered black gutters, zero horizontal divider lines,
//! 3 compatibility aliases `git`/`model`/`models`, and Guarded Navigation for unsaved edits).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        FullSettingsState, LlmProviderRecord, RuntimeBinding, SettingsSection,
        UpdateChannelPreference,
    },
    state::RuntimeSnapshot,
    ui::{
        airspace::{OVERLAY_GUARDED_NAV_MODAL, OverlayAirspaceCoordinator},
        controls::{floating_card, popover_card, primary_button, secondary_button},
        fda_guide::FdaGuideAction,
        i18n::Locale,
        icons::{PeerIconName, peer_icon},
        settings::{
            nav::settings_nav_sidebar,
            personal::{
                appearance_settings_view, general_settings_view, instructions_settings_view,
                shortcuts_settings_view,
            },
            providers::{ProvidersCallbacks, providers_settings_view},
            remote::{RemoteAccessCallbacks, remote_settings_view},
            routing::routing_settings_view,
            runtimes::{RuntimesCallbacks, runtimes_settings_view},
            security::{SecurityCallbacks, security_settings_view},
            updates::{UpdatesCallbacks, updates_settings_view},
            usage::usage_settings_view,
        },
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_TITLE, FrostTheme, SETTINGS_CONTENT_PAD_BOTTOM,
            SETTINGS_CONTENT_PAD_TOP, SETTINGS_CONTENT_PAD_X, SHELL_PADDING,
        },
    },
};

pub mod nav;
pub mod personal;
pub mod providers;
pub mod remote;
pub mod routing;
pub mod runtimes;
pub mod security;
pub mod updates;
pub mod usage;

pub use nav::{SettingsNavGroup, filter_settings_groups, resolve_settings_section};
pub use providers::{BillingCalibrationRenderState, resolve_billing_calibration_state};

/// Pending navigation target intercepted by Guarded Navigation when `dirty == true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedNavTarget {
    SwitchSection(SettingsSection),
    CloseSettings,
}

/// Callback bundle connecting the 11-section Settings Center to `shell.rs` and `RuntimeBridge`.
#[derive(Clone)]
pub struct SettingsCenterCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_open_archive: Rc<dyn Fn()>,
    pub on_set_theme: Rc<dyn Fn(FrostTheme)>,
    pub on_set_locale: Rc<dyn Fn(String)>,
    pub on_save_settings: Rc<dyn Fn(FullSettingsState)>,
    pub on_set_default_runtime: Rc<dyn Fn(String)>,
    pub on_probe_runtime: Rc<dyn Fn(String)>,
    pub on_install_runtime: Rc<dyn Fn(String)>,
    pub on_release_runtime_pool: Rc<dyn Fn()>,
    pub on_save_provider: Rc<dyn Fn(LlmProviderRecord)>,
    pub on_remove_provider: Rc<dyn Fn(String)>,
    pub on_test_provider: Rc<dyn Fn(String)>,
    pub on_add_provider_model: Rc<dyn Fn(String, String, Option<String>)>,
    pub on_remove_provider_model: Rc<dyn Fn(String, String)>,
    pub on_set_default_provider_model: Rc<dyn Fn(String, String)>,
    pub on_fetch_provider_models: Rc<dyn Fn(String, String)>,
    pub on_start_oauth: Rc<dyn Fn(String, String)>,
    pub on_submit_oauth_code: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_save_budget: Rc<dyn Fn(String, String, String, Option<String>)>,
    pub on_update_routing: Rc<dyn Fn(String, RuntimeBinding)>,
    pub on_set_usage_currency: Rc<dyn Fn(String)>,
    pub on_toggle_computer_use: Rc<dyn Fn(bool)>,
    pub on_set_emergency_hotkey: Rc<dyn Fn(String)>,
    pub on_trigger_emergency_stop: Rc<dyn Fn()>,
    pub on_revoke_vault_rule: Rc<dyn Fn(String)>,
    pub on_update_remote: Rc<dyn Fn(bool, bool, bool, String)>,
    pub on_create_pairing: Rc<dyn Fn()>,
    pub on_revoke_remote_device: Rc<dyn Fn(String)>,
    pub on_set_update_channel: Rc<dyn Fn(UpdateChannelPreference)>,
    pub on_auto_check: Rc<dyn Fn(bool)>,
    pub on_check_updates: Rc<dyn Fn()>,
    pub on_download_update: Rc<dyn Fn(bool)>,
    pub on_install_and_restart: Rc<dyn Fn()>,
    pub on_fda_action: Rc<dyn Fn(FdaGuideAction)>,
    pub on_export_diagnostics: Rc<dyn Fn()>,
}

/// Renders the full-width 11-section Settings Center (`224pt` nav + 100% full-width paper card).
#[allow(clippy::too_many_arguments)]
pub fn settings_center_view(
    theme: Signal<FrostTheme>,
    glass_opacity: Signal<u8>,
    snapshot: Signal<RuntimeSnapshot>,
    active_section: Signal<SettingsSection>,
    locate_git: Signal<bool>,
    recording_shortcut: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    webview_available_override: Option<bool>,
    callbacks: SettingsCenterCallbacks,
) -> View {
    let initial_settings = snapshot.with_untracked(|s| s.settings_state.clone());
    let draft = signal(initial_settings);
    let dirty = signal(false);
    // Do not replace the active thumb on background snapshots or older save replies.
    let slider_pending = signal(false);
    // Keep live Core hydration out of a dirty preview. Discard restores the latest snapshot.
    effect(move || {
        if !dirty.get() {
            let saved = snapshot.with(|s| s.settings_state.clone());
            if slider_pending.get_untracked() {
                let matches = draft.with_untracked(|d| {
                    (d.glass_opacity, d.body_font_size, d.code_font_size)
                        == (
                            saved.glass_opacity,
                            saved.body_font_size,
                            saved.code_font_size,
                        )
                });
                if !matches && snapshot.with_untracked(|s| s.command_error.is_none()) {
                    return;
                }
                slider_pending.set(false);
            }
            glass_opacity.set(saved.glass_opacity);
            if draft.get_untracked() != saved {
                draft.set(saved);
            }
        }
    });
    let nav_search = signal(String::new());
    let pending_nav = signal(Option::<GuardedNavTarget>::None);

    // Sync Guarded Navigation modal state with Airspace coordinator
    effect(move || {
        airspace.set_open(OVERLAY_GUARDED_NAV_MODAL, pending_nav.get().is_some());
    });

    let close_cb = Rc::clone(&callbacks.on_close);
    let request_nav = Rc::new(move |target: GuardedNavTarget| {
        if dirty.get_untracked() {
            pending_nav.set(Some(target));
        } else {
            match target {
                GuardedNavTarget::SwitchSection(sec) => {
                    locate_git.set(false);
                    active_section.set(sec);
                }
                GuardedNavTarget::CloseSettings => {
                    recording_shortcut.set(false);
                    close_cb();
                }
            }
        }
    });

    let nav_select_cb = {
        let req = Rc::clone(&request_nav);
        Rc::new(move |sec: SettingsSection| {
            if sec != active_section.get_untracked() {
                req(GuardedNavTarget::SwitchSection(sec));
            }
        })
    };
    let nav_back_cb = {
        let req = Rc::clone(&request_nav);
        Rc::new(move || req(GuardedNavTarget::CloseSettings))
    };

    let cbs_content = callbacks.clone();
    let cbs_guard = callbacks;

    let locale_init = Locale::from_code(&snapshot.with_untracked(|s| s.locale.clone()));
    let zh_init = locale_init.is_zh();

    let guarded_overlay = when(
        move || pending_nav.get().is_some(),
        move || {
            let Some(target) = pending_nav.get() else {
                return view().into_element();
            };
            let pal = theme.get().palette();
            let zh_cur = Locale::from_code(&snapshot.with_untracked(|s| s.locale.clone())).is_zh();
            let close_discard = Rc::clone(&cbs_guard.on_close);
            let close_save = Rc::clone(&cbs_guard.on_close);
            let save_and_go = Rc::clone(&cbs_guard.on_save_settings);

            overlay()
                .w_full()
                .h_full()
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .bg(pal.modal_scrim)
                        .items_center()
                        .justify_center()
                        .child(
                            popover_card(theme)
                                .w(px(420.0))
                                .p(px(20.0))
                                .flex_col()
                                .gap(px(14.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(peer_icon(
                                            PeerIconName::Warning,
                                            16.0,
                                            pal.state_warn,
                                        ))
                                        .child(
                                            text(if zh_cur {
                                                "有尚未保存的修改"
                                            } else {
                                                "Unsaved changes"
                                            })
                                            .text_size(px(FONT_SIZE_TITLE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.graphite_base),
                                        ),
                                )
                                .child(
                                    text(if zh_cur {
                                        "当前设置页包含未保存编辑。离开前请选择保存修改、放弃修改或留在此页继续编辑。"
                                    } else {
                                        "You have unsaved edits on this page. Save, discard, or stay here before leaving."
                                    })
                                    .text_size(px(FONT_SIZE_BODY))
                                    .text_color(pal.graphite_soft),
                                )
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(secondary_button(
                                            theme,
                                            if zh_cur { "留在此页" } else { "Stay" },
                                            None,
                                            move || pending_nav.set(None),
                                        ))
                                        .child(secondary_button(
                                            theme,
                                            if zh_cur { "放弃修改" } else { "Discard" },
                                            None,
                                            move || {
                                                let orig = snapshot
                                                    .with_untracked(|s| s.settings_state.clone());
                                                draft.set(orig);
                                                dirty.set(false);
                                                pending_nav.set(None);
                                                match target {
                                                    GuardedNavTarget::SwitchSection(sec) => {
                                                        locate_git.set(false);
                                                        active_section.set(sec);
                                                    }
                                                    GuardedNavTarget::CloseSettings => {
                                                        recording_shortcut.set(false);
                                                        close_discard();
                                                    }
                                                }
                                            },
                                        ))
                                        .child(primary_button(
                                            theme,
                                            if zh_cur { "保存并离开" } else { "Save & leave" },
                                            Some(PeerIconName::Check),
                                            move || {
                                                let saved = draft.get_untracked();
                                                save_and_go(saved);
                                                dirty.set(false);
                                                pending_nav.set(None);
                                                match target {
                                                    GuardedNavTarget::SwitchSection(sec) => {
                                                        locate_git.set(false);
                                                        active_section.set(sec);
                                                    }
                                                    GuardedNavTarget::CloseSettings => {
                                                        recording_shortcut.set(false);
                                                        close_save();
                                                    }
                                                }
                                            },
                                        )),
                                ),
                        ),
                )
                .into_element()
        },
    );

    let open_providers_req = Rc::clone(&request_nav);
    let content_card = floating_card(theme)
        .flex_1()
        .min_w_0()
        .h_full()
        .flex_col()
        .child(
            scroll().flex_1().w_full().child(
                // 100% FULL-WIDTH content paper surface: padding 28pt 32pt 36pt,
                // STRICTLY ZERO max-width centering and ZERO left/right black gutters!
                view()
                    .w_full()
                    .pt(px(SETTINGS_CONTENT_PAD_TOP))
                    .px(px(SETTINGS_CONTENT_PAD_X))
                    .pb(px(SETTINGS_CONTENT_PAD_BOTTOM))
                    .child(dynamic(move || {
                        view().when_some(snapshot.with(|s| s.command_error.clone()), |v, msg| {
                            v.child(text(msg).text_color(theme.get().palette().graphite_base))
                        })
                    }))
                    .child(dynamic(move || {
                        let sec = active_section.get();
                        let snap = if sec == SettingsSection::Appearance {
                            snapshot.get_untracked()
                        } else {
                            snapshot.get()
                        };
                        let locale = Locale::from_code(&snap.locale);
                        let zh = locale.is_zh();

                        match sec {
                            SettingsSection::General => general_settings_view(
                                theme,
                                zh,
                                draft,
                                dirty,
                                locate_git.get(),
                                Rc::clone(&cbs_content.on_set_locale),
                                Rc::clone(&cbs_content.on_save_settings),
                                Rc::clone(&cbs_content.on_open_archive),
                            ),
                            SettingsSection::Appearance => appearance_settings_view(
                                theme,
                                glass_opacity,
                                slider_pending,
                                snapshot,
                                zh,
                                draft,
                                dirty,
                                Rc::clone(&cbs_content.on_set_theme),
                                Rc::clone(&cbs_content.on_save_settings),
                            ),
                            SettingsSection::Instructions => instructions_settings_view(
                                theme,
                                zh,
                                draft,
                                dirty,
                                Rc::clone(&cbs_content.on_save_settings),
                            ),
                            SettingsSection::Shortcuts => shortcuts_settings_view(
                                theme,
                                zh,
                                draft,
                                dirty,
                                recording_shortcut,
                                Rc::clone(&cbs_content.on_save_settings),
                            ),
                            SettingsSection::Runtimes => {
                                let to_providers = Rc::clone(&open_providers_req);
                                let provider_models: usize =
                                    snap.providers.iter().map(|p| p.model_count).sum();
                                runtimes_settings_view(
                                    theme,
                                    zh,
                                    snap.runtime_directory,
                                    provider_models,
                                    airspace,
                                    RuntimesCallbacks {
                                        on_set_default: Rc::clone(
                                            &cbs_content.on_set_default_runtime,
                                        ),
                                        on_probe: Rc::clone(&cbs_content.on_probe_runtime),
                                        on_install_managed: Rc::clone(
                                            &cbs_content.on_install_runtime,
                                        ),
                                        on_release_pool: Rc::clone(
                                            &cbs_content.on_release_runtime_pool,
                                        ),
                                        on_open_providers: Rc::new(move || {
                                            to_providers(GuardedNavTarget::SwitchSection(
                                                SettingsSection::Providers,
                                            ));
                                        }),
                                    },
                                )
                            }
                            SettingsSection::Providers => providers_settings_view(
                                theme,
                                zh,
                                snap.providers,
                                snap.oauth_session,
                                dirty,
                                airspace,
                                webview_available_override,
                                ProvidersCallbacks {
                                    on_save_provider: Rc::clone(&cbs_content.on_save_provider),
                                    on_remove_provider: Rc::clone(&cbs_content.on_remove_provider),
                                    on_test_provider: Rc::clone(&cbs_content.on_test_provider),
                                    on_add_model: Rc::clone(&cbs_content.on_add_provider_model),
                                    on_remove_model: Rc::clone(
                                        &cbs_content.on_remove_provider_model,
                                    ),
                                    on_set_default_model: Rc::clone(
                                        &cbs_content.on_set_default_provider_model,
                                    ),
                                    on_fetch_models: Rc::clone(
                                        &cbs_content.on_fetch_provider_models,
                                    ),
                                    on_start_oauth: Rc::clone(&cbs_content.on_start_oauth),
                                    on_submit_oauth_code: Rc::clone(
                                        &cbs_content.on_submit_oauth_code,
                                    ),
                                    on_cancel_oauth: Rc::clone(&cbs_content.on_cancel_oauth),
                                    on_save_budget: Rc::clone(&cbs_content.on_save_budget),
                                },
                            ),
                            SettingsSection::Routing => routing_settings_view(
                                theme,
                                locale,
                                snap.model_routing,
                                snap.runtime_catalog,
                                airspace,
                                Rc::clone(&cbs_content.on_update_routing),
                            ),
                            SettingsSection::Usage => usage_settings_view(
                                theme,
                                zh,
                                snap.usage_state,
                                Rc::clone(&cbs_content.on_set_usage_currency),
                            ),
                            SettingsSection::Rules => security_settings_view(
                                theme,
                                zh,
                                snap.security_state,
                                SecurityCallbacks {
                                    on_toggle_computer_use: Rc::clone(
                                        &cbs_content.on_toggle_computer_use,
                                    ),
                                    on_set_emergency_hotkey: Rc::clone(
                                        &cbs_content.on_set_emergency_hotkey,
                                    ),
                                    on_trigger_emergency_stop: Rc::clone(
                                        &cbs_content.on_trigger_emergency_stop,
                                    ),
                                    on_revoke_rule: Rc::clone(&cbs_content.on_revoke_vault_rule),
                                },
                            ),
                            SettingsSection::Remote => remote_settings_view(
                                theme,
                                zh,
                                snap.remote_access,
                                dirty,
                                RemoteAccessCallbacks {
                                    on_update_config: Rc::clone(&cbs_content.on_update_remote),
                                    on_create_pairing: Rc::clone(&cbs_content.on_create_pairing),
                                    on_revoke_device: Rc::clone(
                                        &cbs_content.on_revoke_remote_device,
                                    ),
                                },
                            ),
                            SettingsSection::Updates => updates_settings_view(
                                theme,
                                zh,
                                snap.update_center,
                                snap.updater_state,
                                snap.os_permissions,
                                snap.server_version,
                                UpdatesCallbacks {
                                    on_set_channel: Rc::clone(&cbs_content.on_set_update_channel),
                                    on_auto_check: Rc::clone(&cbs_content.on_auto_check),
                                    on_check_updates: Rc::clone(&cbs_content.on_check_updates),
                                    on_download_update: Rc::clone(&cbs_content.on_download_update),
                                    on_install_and_restart: Rc::clone(
                                        &cbs_content.on_install_and_restart,
                                    ),
                                    on_fda_action: Rc::clone(&cbs_content.on_fda_action),
                                    on_export_diagnostics: Rc::clone(
                                        &cbs_content.on_export_diagnostics,
                                    ),
                                },
                            ),
                        }
                    })),
            ),
        );

    view()
        .flex_1()
        .w_full()
        .h_full()
        .flex_row()
        .child(settings_nav_sidebar(
            theme,
            zh_init,
            active_section,
            nav_search,
            nav_select_cb,
            nav_back_cb,
        ))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .h_full()
                .pt(px(SHELL_PADDING))
                .pr(px(SHELL_PADDING))
                .pb(px(SHELL_PADDING))
                .child(content_card),
        )
        .child(guarded_overlay)
}
