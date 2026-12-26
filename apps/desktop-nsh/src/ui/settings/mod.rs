//! Full-width 10-section Settings Center (`224pt` left nav + 100% full-width floating
//! Frost v2 paper card, zero centered black gutters, zero horizontal divider lines,
//! 3 compatibility aliases `git`/`model`/`models`, and automatic preference persistence).

#![forbid(unsafe_code)]

use std::rc::Rc;
mod channel;
mod session;

use nsh_core::{
    element::{View, scroll},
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
        airspace::OverlayAirspaceCoordinator,
        controls::secondary_button,
        fda_guide::FdaGuideAction,
        i18n::Locale,
        settings::{
            nav::settings_nav_sidebar,
            personal::{
                appearance_settings_view, general_settings_view, instructions_settings_view,
                shortcuts_settings_view,
            },
            providers::{ProvidersCallbacks, providers_settings_view},
            remote::{RemoteAccessCallbacks, remote_settings_view},
            routing::new_bot_defaults,
            runtimes::{RuntimesCallbacks, runtimes_settings_view},
            security::{SecurityCallbacks, security_settings_view},
            updates::{UpdatesCallbacks, updates_settings_view},
            usage::usage_settings_view,
        },
        theme::{
            FrostTheme, SETTINGS_CONTENT_PAD_BOTTOM, SETTINGS_CONTENT_PAD_TOP,
            SETTINGS_CONTENT_PAD_X,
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
pub(crate) mod usage_filters;

pub use nav::{SettingsNavGroup, filter_settings_groups, resolve_settings_section};
pub use providers::{BillingCalibrationRenderState, resolve_billing_calibration_state};

/// Navigation flushes pending preference text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationTarget {
    SwitchSection(SettingsSection),
    CloseSettings,
}

pub type BudgetCallback = Rc<
    dyn Fn(String, String, String, Option<String>, crate::state_wave4::provider_save::ProviderSave),
>;
pub type ModelCallback =
    Rc<dyn Fn(crate::state_wave4::provider_save::ProviderSave, String, Option<String>)>;

/// Callback bundle connecting the 10-section Settings Center to `shell.rs` and `RuntimeBridge`.
#[derive(Clone)]
pub struct SettingsCenterCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_open_archive: Rc<dyn Fn()>,
    pub on_open_onboarding: Rc<dyn Fn()>,
    pub on_toggle_sync_quotas: Rc<dyn Fn(bool)>,
    pub on_set_theme: Rc<dyn Fn(crate::rpc::SettingsAppearanceMode)>,
    pub on_set_locale: Rc<dyn Fn(String)>,
    pub on_save_settings: Rc<dyn Fn(crate::state_wave4::edits::Intent)>,
    pub on_set_default_runtime: Rc<dyn Fn(String)>,
    pub on_probe_runtime: Rc<dyn Fn(String)>,
    pub on_install_runtime: Rc<dyn Fn(String, Option<String>, u64)>,
    pub on_release_runtime_pool: Rc<dyn Fn()>,
    pub on_save_provider:
        Rc<dyn Fn(LlmProviderRecord, crate::state_wave4::provider_save::ProviderSave)>,
    pub on_remove_provider: Rc<dyn Fn(crate::state_wave4::provider_save::ProviderSave)>,
    pub on_test_provider: Rc<dyn Fn(String)>,
    pub on_add_provider_model: ModelCallback,
    pub on_remove_provider_model:
        Rc<dyn Fn(String, crate::state_wave4::provider_save::ProviderSave)>,
    pub on_set_default_provider_model:
        Rc<dyn Fn(String, String, String, crate::state_wave4::edits::Source)>,
    pub on_fetch_provider_models: Rc<dyn Fn(String, String)>,
    pub on_start_oauth: Rc<dyn Fn(String, String)>,
    pub on_submit_oauth_code: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_save_budget: BudgetCallback,
    pub on_update_routing: Rc<dyn Fn(String, RuntimeBinding, String)>,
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

/// Renders the full-width 10-section Settings Center (`224pt` nav + 100% full-width paper card).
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
    let fields = use_context::<super::runtime_fields::RuntimeFields>()
        .unwrap_or_else(|| snapshot.with_untracked(super::runtime_fields::RuntimeFields::new));
    let initial_settings = fields.live.with_untracked(|s| s.settings_state.clone());
    let baseline = signal(
        fields
            .live
            .with_untracked(|s| (s.edits.source, s.edits.revisions.clone())),
    );
    let draft = signal(initial_settings);
    let dirty = signal(false);
    // Do not replace the active thumb on background snapshots or older save replies.
    let slider_pending = signal(false);
    let editing = signal(false);
    let outstanding = signal(None::<u64>);
    let previous_writes = signal(std::collections::BTreeMap::<String, u64>::new());
    let commit = callbacks.on_save_settings.clone();
    let save: Rc<dyn Fn(FullSettingsState)> = Rc::new(move |next| {
        editing.set(false);
        if next.modified.is_empty() {
            return;
        }
        let (source, rev) = baseline.get_untracked();
        let edit = crate::state_wave4::edits::Intent::capture(
            &next,
            source,
            &rev,
            &previous_writes.get_untracked(),
        );
        previous_writes.update(|ops| {
            for key in edit.keys() {
                ops.insert(key, edit.operation);
            }
        });
        outstanding.set(Some(edit.operation));
        draft.update(|d| d.modified.clear());
        commit(edit);
    });
    // Text editing stays mounted. Only the most recent draft may flush.
    let flush = save.clone();
    let sequence = signal(0u64);
    effect(move || {
        if !editing.get() {
            return;
        }
        let next = draft.get();
        let id = sequence.get_untracked() + 1;
        sequence.set(id);
        let cb = flush.clone();
        let task = set_timeout(std::time::Duration::from_millis(450), move || {
            if sequence.try_get() == Some(id) && editing.try_get() == Some(true) {
                cb(next);
            }
        });
        cleanup(move || task.cancel());
    });
    effect(move || {
        let (saved, confirmed, failed, source, revisions) = fields.live.with(|s| {
            (
                s.settings_state.clone(),
                s.edits.confirmed,
                s.edits.failed.clone(),
                s.edits.source,
                s.edits.revisions.clone(),
            )
        });
        let previous = baseline.get_untracked().0;
        if previous.client != 0 && source.client != 0 && previous.client != source.client {
            outstanding.set(None);
            previous_writes.update(|ops| ops.clear());
            editing.set(false);
            slider_pending.set(false);
            draft.set(saved.clone());
        }
        if editing.get() {
            return;
        }
        if let Some(op) = outstanding.get() {
            if op != confirmed || !failed.is_empty() {
                return;
            }
            outstanding.set(None);
            previous_writes.update(|ops| ops.clear());
            slider_pending.set(false);
        }
        baseline.set((source, revisions));
        if !slider_pending.get_untracked() {
            glass_opacity.set(saved.glass_opacity);
            if draft.get_untracked() != saved {
                draft.set(saved);
            }
        }
    });
    let nav_search = signal(String::new());
    let close_cb = callbacks.on_close.clone();
    let flush_nav = save.clone();
    let request_nav = Rc::new(move |target: NavigationTarget| {
        if editing.get_untracked() {
            flush_nav(draft.get_untracked());
        }
        recording_shortcut.set(false);
        match target {
            NavigationTarget::SwitchSection(sec) => {
                locate_git.set(false);
                active_section.set(sec);
            }
            NavigationTarget::CloseSettings => close_cb(),
        }
    });

    let nav_select_cb = {
        let req = Rc::clone(&request_nav);
        Rc::new(move |sec: SettingsSection| {
            if sec != active_section.get_untracked() {
                req(NavigationTarget::SwitchSection(sec));
            }
        })
    };
    let nav_back_cb = {
        let req = Rc::clone(&request_nav);
        Rc::new(move || req(NavigationTarget::CloseSettings))
    };

    provide_context(session::EngineDraft::new());
    let channel_draft = channel::ChannelDraft::new(fields.live);
    provide_context(channel_draft);
    provide_context(session::OtherDraft {
        relay_enabled: signal(snapshot.with_untracked(|s| s.remote_access.relay_enabled)),
        relay: signal(snapshot.with_untracked(|s| s.remote_access.relay_url.clone())),
        recording: signal(false),
    });
    // Only transitions that change the form identity may replace its inputs.
    let provider_page = computed(move || {
        fields.live.with(|s| {
            (
                s.edits.source,
                s.providers
                    .iter()
                    .map(channel::identity)
                    .collect::<Vec<_>>(),
                s.settings_domain_errors.get("providers").cloned(),
                s.oauth_session.clone(),
            )
        })
    });
    let routing_revision = computed(move || fields.live.with(|s| s.edits.routing_revision.clone()));
    let model_count = computed(move || {
        fields
            .live
            .with(|s| s.providers.iter().map(|p| p.model_count).sum::<usize>())
    });
    let security = computed(move || {
        fields
            .live
            .with(|s| (s.security_state.clone(), s.os_permissions.clone()))
    });
    let remote = computed(move || fields.live.with(|s| s.remote_access.clone()));
    let updates = computed(move || {
        fields.live.with(|s| {
            (
                s.update_center.clone(),
                s.updater_state.clone(),
                s.os_permissions.clone(),
                s.server_version.clone(),
            )
        })
    });
    let cbs_content = callbacks.clone();
    let retry = save.clone();

    let locale_init = Locale::from_code(&snapshot.with_untracked(|s| s.locale.clone()));
    let zh_init = locale_init.is_zh();

    if let Some(dispatch) = use_context::<crate::ui::shell_wave4::SettingsDispatch>() {
        let previous = signal(Vec::<String>::new());
        effect(move || {
            if active_section.get() != SettingsSection::Rules {
                previous.set(vec![]);
                return;
            }
            let ids = snapshot.with(|s| {
                s.bots
                    .iter()
                    .map(|b| b.workspace_id.clone())
                    .collect::<Vec<_>>()
            });
            if previous.get_untracked() != ids {
                previous.set(ids.clone());
                (dispatch.0)(crate::state::AppCommand::ReadAllAccess(ids));
            }
        });
    }
    let open_providers_req = Rc::clone(&request_nav);
    let settings_scroll = nsh_core::element::element_ref();
    let keep_usage_bottom_capture = crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref()
            == Ok("r45-native-settings-usage-bottom");
    if keep_usage_bottom_capture {
        let _task = set_timeout(std::time::Duration::from_millis(120), move || {
            settings_scroll.scroll_to_end(false);
        });
    } else {
        // Shared Settings Scroll must reset immediately to y = 0 when switching sections
        // so the user never lands halfway down a newly opened page (`longbridge/nsh#6571`).
        let last_section = signal(active_section.get_untracked());
        effect(move || {
            let next = active_section.get();
            if last_section.get_untracked() != next {
                last_section.set(next);
                settings_scroll.scroll_to_offset(px(0.0), false);
            }
        });
    }
    let error_strip_retry = retry.clone();
    let error_strip = dynamic(move || {
        let error = fields.error.get();
        let current_sec = active_section.get();
        let providers_empty = fields.live.with(|s| s.providers.is_empty());
        let domain_err = fields.live.with(|s| {
            let keys: &[&str] = match current_sec {
                SettingsSection::General
                | SettingsSection::Appearance
                | SettingsSection::Shortcuts => &["settings"],
                SettingsSection::Instructions => &["settings", "global_rules"],
                SettingsSection::Runtimes => &["routing"],
                SettingsSection::Providers => &["providers", "catalog", "routing"],
                SettingsSection::Rules => {
                    &["sandbox", "sandbox_hooks", "vault_rules", "computer_use"]
                }
                SettingsSection::Usage | SettingsSection::Remote | SettingsSection::Updates => &[],
            };
            keys.iter()
                .filter(|k| {
                    // Providers renders an inline error card when the list failed to load.
                    !(current_sec == SettingsSection::Providers
                        && **k == "providers"
                        && providers_empty)
                })
                .find_map(|k| {
                    s.settings_domain_errors
                        .get(*k)
                        .map(|m| ((*k).to_owned(), m.clone()))
                })
        });
        let pal = theme.get().palette();
        if let Some(msg) = error {
            let cb_retry = error_strip_retry.clone();
            let dispatch_dismiss = use_context::<super::shell_wave4::SettingsDispatch>();
            let dispatch_retry = dispatch_dismiss.clone();
            let copy_bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
            let copy_msg = msg.clone();
            let has_pending = !draft.with_untracked(|d| d.modified.is_empty());
            view()
                .w_full()
                .flex_shrink_0()
                .pt(px(16.))
                .px(px(SETTINGS_CONTENT_PAD_X))
                .child(
                    view()
                        .test_id("settings-error-banner")
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(crate::ui::theme::RADIUS_SHEET))
                        .bg(pal.paper_raised)
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .child(text(msg).text_color(pal.state_danger).text_size(px(12.))),
                        )
                        .when_some(copy_bridge, |v, cb| {
                            let copied = signal(false);
                            v.child(
                                crate::ui::controls::ghost_button(
                                    theme,
                                    if copied.get() {
                                        if zh_init { "已复制" } else { "Copied" }
                                    } else if zh_init {
                                        "复制诊断"
                                    } else {
                                        "Copy"
                                    },
                                    Some(if copied.get() {
                                        crate::ui::icons::PeerIconName::Check
                                    } else {
                                        crate::ui::icons::PeerIconName::Copy
                                    }),
                                    move || {
                                        crate::ui::action_feedback::copy_with_feedback(
                                            cb.clone(),
                                            copy_msg.clone(),
                                            Some(copied),
                                        );
                                    },
                                )
                                .test_id("settings-error-copy-btn"),
                            )
                        })
                        .child(secondary_button(
                            theme,
                            if zh_init { "重试" } else { "Retry" },
                            None,
                            move || {
                                if has_pending {
                                    cb_retry(draft.get_untracked());
                                } else if let Some(ref d) = dispatch_retry {
                                    (d.0)(crate::state::AppCommand::RefreshSettings);
                                }
                            },
                        ))
                        .when_some(dispatch_dismiss, |v, d| {
                            v.child(crate::ui::controls::icon_button(
                                theme,
                                crate::ui::icons::PeerIconName::Close,
                                12.0,
                                24.0,
                                if zh_init { "关闭提示" } else { "Dismiss" },
                                || false,
                                move || (d.0)(crate::state::AppCommand::DismissCommandError),
                            ))
                        }),
                )
        } else if let Some((dom_key, dom_msg)) = domain_err {
            let dispatch_retry = use_context::<super::shell_wave4::SettingsDispatch>();
            let dispatch_dismiss = dispatch_retry.clone();
            let copy_bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
            let copy_msg = dom_msg.clone();
            let dk_dismiss = dom_key.clone();
            view()
                .w_full()
                .flex_shrink_0()
                .pt(px(16.))
                .px(px(SETTINGS_CONTENT_PAD_X))
                .child(
                    view()
                        .test_id("settings-domain-error-banner")
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(crate::ui::theme::RADIUS_SHEET))
                        .bg(pal.paper_raised)
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .child(text(dom_msg).text_color(pal.state_warn).text_size(px(12.))),
                        )
                        .when_some(copy_bridge, |v, cb| {
                            let copied = signal(false);
                            v.child(
                                crate::ui::controls::ghost_button(
                                    theme,
                                    if copied.get() {
                                        if zh_init { "已复制" } else { "Copied" }
                                    } else if zh_init {
                                        "复制诊断"
                                    } else {
                                        "Copy"
                                    },
                                    Some(if copied.get() {
                                        crate::ui::icons::PeerIconName::Check
                                    } else {
                                        crate::ui::icons::PeerIconName::Copy
                                    }),
                                    move || {
                                        crate::ui::action_feedback::copy_with_feedback(
                                            cb.clone(),
                                            copy_msg.clone(),
                                            Some(copied),
                                        );
                                    },
                                )
                                .test_id("settings-domain-error-copy-btn"),
                            )
                        })
                        .when_some(dispatch_retry, |v, d| {
                            v.child(secondary_button(
                                theme,
                                if zh_init { "重试" } else { "Retry" },
                                None,
                                move || (d.0)(crate::state::AppCommand::RefreshSettings),
                            ))
                        })
                        .when_some(dispatch_dismiss, |v, d| {
                            v.child(crate::ui::controls::icon_button(
                                theme,
                                crate::ui::icons::PeerIconName::Close,
                                12.0,
                                24.0,
                                if zh_init { "关闭提示" } else { "Dismiss" },
                                || false,
                                move || {
                                    (d.0)(crate::state::AppCommand::DismissSettingsDomainError(
                                        dk_dismiss.clone(),
                                    ))
                                },
                            ))
                        }),
                )
        } else {
            view()
        }
    });
    let content_card = view()
        .bg(move || theme.get().palette().paper_sheet)
        .flex_1()
        .min_w_0()
        .h_full()
        .flex_col()
        .child(error_strip)
        .child(
            scroll()
                .flex_1()
                .w_full()
                .element_ref(&settings_scroll)
                .child(
                    // 100% FULL-WIDTH content paper surface: padding 28pt 32pt 36pt,
                    // STRICTLY ZERO max-width centering and ZERO left/right black gutters!
                    view()
                        .w_full()
                        .bind_opacity(&crate::ui::motion::tab(move || active_section.get()))
                        .pt(px(SETTINGS_CONTENT_PAD_TOP))
                        .px(px(SETTINGS_CONTENT_PAD_X))
                        .pb(px(SETTINGS_CONTENT_PAD_BOTTOM))
                        .child(dynamic(move || {
                            let sec = active_section.get();
                            let mut snap = snapshot.get_untracked();
                            match sec {
                                SettingsSection::Providers => {
                                    let _ = provider_page.get();
                                    (snap.providers, snap.oauth_session) =
                                        fields.live.with_untracked(|s| {
                                            (s.providers.clone(), s.oauth_session.clone())
                                        })
                                }
                                SettingsSection::Rules => {
                                    (snap.security_state, snap.os_permissions) = security.get()
                                }
                                SettingsSection::Remote => snap.remote_access = remote.get(),
                                SettingsSection::Updates => {
                                    (
                                        snap.update_center,
                                        snap.updater_state,
                                        snap.os_permissions,
                                        snap.server_version,
                                    ) = updates.get()
                                }
                                _ => {}
                            }
                            let locale = Locale::from_code(&snap.locale);
                            let zh = locale.is_zh();

                            match sec {
                                SettingsSection::General => nsh_core::element::untracked(|| {
                                    general_settings_view(
                                        theme,
                                        zh,
                                        draft,
                                        editing,
                                        locate_git.get(),
                                        Rc::clone(&cbs_content.on_set_locale),
                                        save.clone(),
                                        Rc::clone(&cbs_content.on_open_archive),
                                        Rc::clone(&cbs_content.on_open_onboarding),
                                    )
                                }),
                                SettingsSection::Appearance => appearance_settings_view(
                                    theme,
                                    glass_opacity,
                                    slider_pending,
                                    fields.live,
                                    zh,
                                    draft,
                                    editing,
                                    Rc::clone(&cbs_content.on_set_theme),
                                    save.clone(),
                                ),
                                SettingsSection::Instructions => {
                                    nsh_core::element::untracked(|| {
                                        instructions_settings_view(
                                            theme,
                                            zh,
                                            draft,
                                            editing,
                                            save.clone(),
                                        )
                                    })
                                }
                                SettingsSection::Shortcuts => shortcuts_settings_view(
                                    theme,
                                    zh,
                                    draft,
                                    editing,
                                    recording_shortcut,
                                    save.clone(),
                                ),
                                SettingsSection::Runtimes => {
                                    let to_providers = Rc::clone(&open_providers_req);
                                    let provider_models: usize = model_count.get();
                                    runtimes_settings_view(
                                        theme,
                                        zh,
                                        fields.directory.get(),
                                        provider_models,
                                        airspace,
                                        new_bot_defaults(
                                            theme,
                                            locale,
                                            fields.routing.get_untracked(),
                                            fields.catalog.get_untracked(),
                                            airspace,
                                            {
                                                let commit =
                                                    Rc::clone(&cbs_content.on_update_routing);
                                                let expected = routing_revision.get();
                                                Rc::new(move |slot, binding| {
                                                    commit(slot, binding, expected.clone())
                                                })
                                            },
                                        ),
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
                                                to_providers(NavigationTarget::SwitchSection(
                                                    SettingsSection::Providers,
                                                ));
                                            }),
                                            on_open_onboarding: Rc::clone(
                                                &cbs_content.on_open_onboarding,
                                            ),
                                        },
                                    )
                                }
                                SettingsSection::Providers => providers_settings_view(
                                    theme,
                                    zh,
                                    snap.providers,
                                    snap.oauth_session,
                                    airspace,
                                    webview_available_override,
                                    ProvidersCallbacks {
                                        on_save_provider: Rc::clone(&cbs_content.on_save_provider),
                                        on_remove_provider: Rc::clone(
                                            &cbs_content.on_remove_provider,
                                        ),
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
                                SettingsSection::Usage => usage_settings_view(
                                    theme,
                                    zh,
                                    computed(move || fields.live.with(|s| s.usage_state.clone())),
                                    snap.bots
                                        .iter()
                                        .map(|b| (b.bot_id.clone(), b.profile.display_name.clone()))
                                        .collect(),
                                    snap.settings_state.sync_runtime_quotas,
                                    Rc::clone(&cbs_content.on_toggle_sync_quotas),
                                ),
                                SettingsSection::Rules => security_settings_view(
                                    theme,
                                    zh,
                                    snap.security_state,
                                    SecurityCallbacks {
                                        guide: (snap.os_permissions.platform == "macos").then(
                                            || {
                                                let cb = cbs_content.on_fda_action.clone();
                                                let permissions = snap.os_permissions;
                                                Rc::new(move || {
                                                    let cb = cb.clone();
                                                    super::fda_guide::fda_drag_guide_card(
                                                        &permissions,
                                                        theme.get(),
                                                        zh,
                                                        false,
                                                        move |a| cb(a),
                                                    )
                                                })
                                                    as Rc<dyn Fn() -> View>
                                            },
                                        ),
                                        on_toggle_computer_use: Rc::clone(
                                            &cbs_content.on_toggle_computer_use,
                                        ),
                                        on_set_emergency_hotkey: Rc::clone(
                                            &cbs_content.on_set_emergency_hotkey,
                                        ),
                                        on_trigger_emergency_stop: Rc::clone(
                                            &cbs_content.on_trigger_emergency_stop,
                                        ),
                                        on_revoke_rule: Rc::clone(
                                            &cbs_content.on_revoke_vault_rule,
                                        ),
                                    },
                                ),
                                SettingsSection::Remote => remote_settings_view(
                                    theme,
                                    zh,
                                    snap.remote_access,
                                    dirty,
                                    RemoteAccessCallbacks {
                                        on_update_config: Rc::clone(&cbs_content.on_update_remote),
                                        on_create_pairing: Rc::clone(
                                            &cbs_content.on_create_pairing,
                                        ),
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
                                        on_set_channel: Rc::clone(
                                            &cbs_content.on_set_update_channel,
                                        ),
                                        on_auto_check: Rc::clone(&cbs_content.on_auto_check),
                                        on_check_updates: Rc::clone(&cbs_content.on_check_updates),
                                        on_download_update: Rc::clone(
                                            &cbs_content.on_download_update,
                                        ),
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
        .child(view().flex_1().min_w_0().h_full().child(content_card))
        .when_some(use_context::<crate::ui::controls::NoticeBus>(), |v, bus| {
            v.child(
                view()
                    .absolute()
                    .top(px(32.))
                    .right(px(36.))
                    .pointer_events(nsh_core::PointerEvents::BoxNone)
                    .child(crate::ui::controls::peer_feedback_toast(
                        theme, bus, zh_init, None,
                    )),
            )
        })
        .child(dynamic(move || {
            let _ = retry;
            let saved = fields.live.with(|s| s.settings_saved);
            let pal = theme.get().palette();
            let mut feedback = view()
                .absolute()
                .top(px(32.))
                .right(px(36.))
                .rounded(px(crate::ui::theme::RADIUS_SHEET))
                .overflow_hidden()
                .pointer_events(nsh_core::PointerEvents::None);
            if (active_section.get() != SettingsSection::Providers || !channel_draft.dirty())
                && outstanding.get().is_none()
                && !editing.get()
                && let Some(left) = saved
                    .and_then(|t| std::time::Duration::from_millis(1500).checked_sub(t.elapsed()))
            {
                let show = signal(true);
                let task = set_timeout(left, move || {
                    let _ = show.try_set(false);
                });
                cleanup(move || task.cancel());
                let toast =
                    super::motion::Presence::panel(move || show.get(), false, 4., 150., 150.);
                feedback = feedback.child(when(
                    move || toast.mounted.get(),
                    move || {
                        toast.bind(
                            view().child(
                                text(if zh_init { "已保存" } else { "Saved" })
                                    .px(px(16.))
                                    .py(px(8.))
                                    .text_color(pal.graphite_soft),
                            ),
                        )
                    },
                ));
            }
            feedback
        }))
}

#[cfg(test)]
mod r45_settings_banner_tests {
    use super::*;

    fn noop_callbacks() -> SettingsCenterCallbacks {
        SettingsCenterCallbacks {
            on_close: Rc::new(|| {}),
            on_open_archive: Rc::new(|| {}),
            on_open_onboarding: Rc::new(|| {}),
            on_toggle_sync_quotas: Rc::new(|_| {}),
            on_set_theme: Rc::new(|_| {}),
            on_set_locale: Rc::new(|_| {}),
            on_save_settings: Rc::new(|_| {}),
            on_set_default_runtime: Rc::new(|_| {}),
            on_probe_runtime: Rc::new(|_| {}),
            on_install_runtime: Rc::new(|_, _, _| {}),
            on_release_runtime_pool: Rc::new(|| {}),
            on_save_provider: Rc::new(|_, _| {}),
            on_remove_provider: Rc::new(|_| {}),
            on_test_provider: Rc::new(|_| {}),
            on_add_provider_model: Rc::new(|_, _, _| {}),
            on_remove_provider_model: Rc::new(|_, _| {}),
            on_set_default_provider_model: Rc::new(|_, _, _, _| {}),
            on_fetch_provider_models: Rc::new(|_, _| {}),
            on_start_oauth: Rc::new(|_, _| {}),
            on_submit_oauth_code: Rc::new(|_, _| {}),
            on_cancel_oauth: Rc::new(|_| {}),
            on_save_budget: Rc::new(|_, _, _, _, _| {}),
            on_update_routing: Rc::new(|_, _, _| {}),
            on_toggle_computer_use: Rc::new(|_| {}),
            on_set_emergency_hotkey: Rc::new(|_| {}),
            on_trigger_emergency_stop: Rc::new(|| {}),
            on_revoke_vault_rule: Rc::new(|_| {}),
            on_update_remote: Rc::new(|_, _, _, _| {}),
            on_create_pairing: Rc::new(|| {}),
            on_revoke_remote_device: Rc::new(|_| {}),
            on_set_update_channel: Rc::new(|_| {}),
            on_auto_check: Rc::new(|_| {}),
            on_check_updates: Rc::new(|| {}),
            on_download_update: Rc::new(|_| {}),
            on_install_and_restart: Rc::new(|| {}),
            on_fda_action: Rc::new(|_| {}),
            on_export_diagnostics: Rc::new(|| {}),
        }
    }

    fn rects_overlap(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
        a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
    }

    #[test]
    fn r45_settings_providers_error_layout_has_no_overlap_and_no_duplicate_banner() {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Obsidian);
            let glass = signal(72u8);
            let mut snap = RuntimeSnapshot {
                locale: "zh-CN".into(),
                ..Default::default()
            };
            snap.settings_domain_errors.insert(
                "providers".into(),
                "模型提供商未能加载（Peer Core protocol error: failed decoding 'classic.llm.providers.groups' response: invalid type: null, expected a string at line 1 column 284）".into(),
            );
            let fields = crate::ui::runtime_fields::RuntimeFields::new(&snap);
            let snapshot = signal(snap);
            provide_context(fields);
            provide_context(crate::ui::controls::NoticeBus::new());
            provide_context(crate::state::RuntimeBridge::new_isolated());
            let active = signal(SettingsSection::Providers);
            let locate_git = signal(false);
            let recording = signal(false);
            let airspace = OverlayAirspaceCoordinator::new();
            view().w_full().h_full().child(settings_center_view(
                theme,
                glass,
                snapshot,
                active,
                locate_git,
                recording,
                airspace,
                Some(false),
                noop_callbacks(),
            ))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
            .unwrap();
        app.wait_for("id:providers-load-error-card").unwrap();
        app.wait_for("id:providers-load-copy-diagnostic-btn")
            .unwrap();
        let nodes = app.screen().layout_nodes();
        assert!(
            nodes
                .iter()
                .all(|n| n.test_id.as_deref() != Some("settings-domain-error-banner")),
            "providers inline error card must not also mount duplicate top banner"
        );
        let add_btn = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("providers-add-btn"))
            .expect("providers-add-btn must be mounted");
        let card = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("providers-load-error-card"))
            .expect("providers-load-error-card must be mounted");
        assert!(
            !rects_overlap(
                (
                    add_btn.bounds.origin.x.0,
                    add_btn.bounds.origin.y.0,
                    add_btn.bounds.size.width.0,
                    add_btn.bounds.size.height.0,
                ),
                (
                    card.bounds.origin.x.0,
                    card.bounds.origin.y.0,
                    card.bounds.size.width.0,
                    card.bounds.size.height.0,
                ),
            ),
            "add button {:?} must not overlap error card {:?}",
            add_btn.bounds,
            card.bounds
        );
    }

    #[test]
    fn r45_settings_command_error_banner_sits_in_flow_above_content() {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Obsidian);
            let glass = signal(72u8);
            let snap = RuntimeSnapshot {
                locale: "zh-CN".into(),
                command_error: Some(
                    "通用偏好设置未能保存（Peer Core protocol error: failed decoding 'settings.update' response: invalid type: null, expected a string at line 1 column 142）".into(),
                ),
                ..Default::default()
            };
            let fields = crate::ui::runtime_fields::RuntimeFields::new(&snap);
            let snapshot = signal(snap);
            provide_context(fields);
            provide_context(crate::ui::controls::NoticeBus::new());
            provide_context(crate::state::RuntimeBridge::new_isolated());
            let active = signal(SettingsSection::Appearance);
            let locate_git = signal(false);
            let recording = signal(false);
            let airspace = OverlayAirspaceCoordinator::new();
            view().w_full().h_full().child(settings_center_view(
                theme,
                glass,
                snapshot,
                active,
                locate_git,
                recording,
                airspace,
                Some(false),
                noop_callbacks(),
            ))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
            .unwrap();
        app.wait_for("id:settings-error-banner").unwrap();
        app.wait_for("id:settings-error-copy-btn").unwrap();
        let nodes = app.screen().layout_nodes();
        let banner = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("settings-error-banner"))
            .expect("settings-error-banner must be mounted");
        assert!(
            banner.bounds.origin.y.0 <= 24.0 && banner.bounds.size.width.0 >= 400.0,
            "banner must sit in flow at top of content card, got {:?}",
            banner.bounds
        );
    }
}
