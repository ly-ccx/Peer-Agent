//! Full-width 10-section Settings Center (`224pt` left nav + 100% full-width floating
//! Frost v2 paper card, zero centered black gutters, zero horizontal divider lines,
//! 3 compatibility aliases `git`/`model`/`models`, and automatic preference persistence).

#![forbid(unsafe_code)]

use std::rc::Rc;
mod channel;
mod readiness;
#[doc(hidden)]
pub use readiness::prepare_frozen_preference_controls;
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

#[derive(Clone, Debug, PartialEq)]
struct ContinuityEntry {
    source: crate::state_wave4::edits::Source,
    draft: FullSettingsState,
    revisions: crate::state_wave4::edits::Revisions,
    editing: bool,
    outstanding: Option<u64>,
    nav_search: String,
}

/// Shell-owned same-source continuity across locale remounts and reopen while
/// an unconfirmed write or pending draft is still active on the exact same Source.
/// Never acts as an authority; discarded on client/source change or clean close.
#[derive(Clone, Copy)]
pub(crate) struct SettingsContinuity {
    entry: Signal<Option<ContinuityEntry>>,
    view_mode: Signal<crate::state::ShellViewMode>,
}

impl SettingsContinuity {
    pub(crate) fn new(view_mode: Signal<crate::state::ShellViewMode>) -> Self {
        Self {
            entry: signal(None),
            view_mode,
        }
    }

    pub(crate) fn is_open(self) -> bool {
        nsh_core::element::untracked(|| {
            self.view_mode.try_get() == Some(crate::state::ShellViewMode::SettingsCenter)
        })
    }

    pub(crate) fn on_close(self, settled: u64) {
        let next = nsh_core::element::untracked(|| {
            self.entry
                .try_get()
                .flatten()
                .filter(|cached| cached.outstanding.is_some_and(|op| op > settled))
                .map(|mut cached| {
                    cached.editing = false;
                    cached.nav_search.clear();
                    cached
                })
        });
        let _ = self.entry.try_set(next);
    }

    fn on_close_with(
        self,
        settled: u64,
        source: crate::state_wave4::edits::Source,
        revisions: crate::state_wave4::edits::Revisions,
        draft: FullSettingsState,
        outstanding: Option<u64>,
    ) {
        if source.client != 0 && outstanding.is_some_and(|op| op > settled) {
            let _ = self.entry.try_set(Some(ContinuityEntry {
                source,
                draft,
                revisions,
                editing: false,
                outstanding,
                nav_search: String::new(),
            }));
        } else {
            let _ = self.entry.try_set(None);
        }
    }
}

fn preserve_failed_draft_fields(
    mut next_draft: FullSettingsState,
    cur: &FullSettingsState,
    failed: &std::collections::BTreeMap<String, u64>,
    pref_failure: Option<&crate::state_wave4::edits::PreferenceFailure>,
    source: crate::state_wave4::edits::Source,
) -> FullSettingsState {
    let has_failed_field = |field: &str| {
        failed.contains_key(field)
            || pref_failure.is_some_and(|f| {
                f.source.client == source.client && f.fields.iter().any(|k| k == field)
            })
    };
    if has_failed_field("git.branchPrefix") {
        next_draft.git_branch_prefix = cur.git_branch_prefix.clone();
    }
    if has_failed_field("git.defaultWorktreeBase") {
        next_draft.default_worktree_base = cur.default_worktree_base.clone();
    }
    if has_failed_field("systemInstructions") {
        next_draft.system_instructions = cur.system_instructions.clone();
    }
    if has_failed_field("appearance.diffStyle") {
        next_draft.diff_style = cur.diff_style;
    }
    if has_failed_field("appearance.chatAmbientStyle") {
        next_draft.chat_ambient_style = cur.chat_ambient_style;
    }
    if has_failed_field("appearance.glassOpacity") {
        next_draft.glass_opacity = cur.glass_opacity;
    }
    if has_failed_field("appearance.bodyFontSize") {
        next_draft.body_font_size = cur.body_font_size;
    }
    if has_failed_field("appearance.codeFontSize") {
        next_draft.code_font_size = cur.code_font_size;
    }
    if has_failed_field("replyLanguage") {
        next_draft.reply_language = cur.reply_language.clone();
    }
    for binding in &mut next_draft.shortcuts {
        let field = if binding.id == "computer_use_emergency_stop" {
            "emergencyStopHotkey".to_owned()
        } else {
            format!("shortcuts.{}", binding.id)
        };
        if has_failed_field(&field)
            && let Some(prev) = cur.shortcuts.iter().find(|b| b.id == binding.id)
        {
            binding.accelerator = prev.accelerator.clone();
        }
    }
    next_draft
}

fn is_preference_error_section(
    sec: SettingsSection,
    failure: &crate::state_wave4::edits::PreferenceFailure,
) -> bool {
    matches!(
        sec,
        SettingsSection::General
            | SettingsSection::Appearance
            | SettingsSection::Instructions
            | SettingsSection::Shortcuts
    ) || (sec == SettingsSection::Rules
        && failure.fields.iter().any(|k| k == "emergencyStopHotkey"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorBannerDismiss {
    Command,
    PreferenceOnly,
    ProviderOnly,
}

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
    pub on_start_oauth: Rc<dyn Fn(String, String, String, crate::state_wave4::edits::Source)>,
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
    let opened = std::time::Instant::now();
    let continuity = use_context::<SettingsContinuity>();
    let (
        initial_source,
        initial_revisions,
        initial_saved,
        initial_settled,
        initial_failed,
        initial_pref_failure,
    ) = fields.live.with_untracked(|s| {
        (
            s.edits.source,
            s.edits.revisions.clone(),
            s.settings_state.clone(),
            s.edits.settled,
            s.edits.failed.clone(),
            s.edits.preference_failure.clone(),
        )
    });
    let restored = continuity.and_then(|c| {
        c.entry.with_untracked(|e| {
            e.as_ref().and_then(|cached| {
                let same_source = cached.source.client != 0 && cached.source == initial_source;
                if !same_source {
                    return None;
                }
                let has_inflight = cached.outstanding.is_some_and(|op| op > initial_settled);
                let has_pending_failure =
                    !initial_failed.is_empty() || initial_pref_failure.is_some();
                (c.is_open() || has_inflight || has_pending_failure).then(|| cached.clone())
            })
        })
    });
    if let Some(c) = continuity
        && restored.is_none()
    {
        let _ = c.entry.try_set(None);
    }
    let (
        initial_settings,
        initial_baseline_revs,
        initial_editing,
        initial_outstanding,
        initial_search,
    ) = if let Some(mut cached) = restored {
        cached.draft.locale = initial_saved.locale.clone();
        let keep_outstanding = cached.outstanding.filter(|op| *op > initial_settled);
        let next_draft = if cached.editing || keep_outstanding.is_some() {
            cached.draft
        } else {
            preserve_failed_draft_fields(
                initial_saved,
                &cached.draft,
                &initial_failed,
                initial_pref_failure.as_ref(),
                initial_source,
            )
        };
        let revs = if initial_revisions.is_empty() {
            cached.revisions
        } else {
            initial_revisions
        };
        (
            next_draft,
            revs,
            cached.editing,
            keep_outstanding,
            cached.nav_search,
        )
    } else {
        (initial_saved, initial_revisions, false, None, String::new())
    };
    let baseline = signal((initial_source, initial_baseline_revs));
    let draft = signal(initial_settings);
    let dirty = signal(false);
    // Do not replace the active thumb on background snapshots or older save replies.
    let slider_pending = signal(false);
    let editing = signal(initial_editing);
    let outstanding = signal(initial_outstanding);
    let commit = callbacks.on_save_settings.clone();
    let commit_retry = callbacks.on_save_settings.clone();
    let theme_retry = callbacks.on_set_theme.clone();
    if let Some(bridge_cleanup) = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>() {
        cleanup(move || {
            if continuity.is_some_and(SettingsContinuity::is_open) {
                return;
            }
            bridge_cleanup.update_snapshot(crate::state_wave4::edits::clear_abandoned_failures);
            if let Some(c) = continuity {
                c.on_close(bridge_cleanup.snapshot().edits.settled);
            }
        });
    }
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
            &std::collections::BTreeMap::new(),
        );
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
        let (saved, settled, failed, pref_failure, source, revisions, last_writer) =
            fields.live.with(|s| {
                (
                    s.settings_state.clone(),
                    s.edits.settled,
                    s.edits.failed.clone(),
                    s.edits.preference_failure.clone(),
                    s.edits.source,
                    s.edits.revisions.clone(),
                    s.edits.last_writer.clone(),
                )
            });
        let previous = baseline.get_untracked().0;
        let client_switched =
            previous.client != 0 && source.client != 0 && previous.client != source.client;
        let source_changed =
            previous != source && (previous.connection != 0 || previous.attachment != 0);
        if client_switched {
            outstanding.set(None);
            editing.set(false);
            slider_pending.set(false);
            draft.set(saved.clone());
        } else if source_changed {
            // Same-client disconnect or reconnect invalidates pre-disconnect writes and
            // predecessor chains while preserving active text editing drafts.
            outstanding.set(None);
            slider_pending.set(false);
        }
        if editing.get() {
            return;
        }
        if let Some(op) = outstanding.get() {
            if settled < op {
                let needs_local_advance = baseline.with_untracked(|(base_src, base_revs)| {
                    *base_src == source
                        && last_writer.iter().any(|(field, (lw_op, lw_rev))| {
                            *lw_op <= op
                                && revisions.get(field) == Some(lw_rev)
                                && base_revs.get(field) != Some(lw_rev)
                        })
                });
                if needs_local_advance {
                    baseline.update(|(base_src, base_revs)| {
                        if *base_src == source {
                            for (field, (lw_op, lw_rev)) in &last_writer {
                                if *lw_op <= op && revisions.get(field) == Some(lw_rev) {
                                    base_revs.insert(field.clone(), lw_rev.clone());
                                }
                            }
                        }
                    });
                }
                return;
            }
            outstanding.set(None);
            slider_pending.set(false);
        }
        baseline.set((source, revisions));
        if !slider_pending.get_untracked() {
            let next_draft = if (!failed.is_empty() || pref_failure.is_some()) && !client_switched {
                let cur = draft.get_untracked();
                preserve_failed_draft_fields(
                    saved.clone(),
                    &cur,
                    &failed,
                    pref_failure.as_ref(),
                    source,
                )
            } else {
                saved.clone()
            };
            glass_opacity.set(next_draft.glass_opacity);
            if draft.get_untracked() != next_draft {
                draft.set(next_draft);
            }
        }
    });
    let nav_search = signal(initial_search);
    if let Some(c) = continuity {
        effect(move || {
            let (src, revs) = baseline.get();
            let cur_draft = draft.get();
            let cur_editing = editing.get();
            let cur_outstanding = outstanding.get();
            let cur_search = nav_search.get();
            if src.client != 0 {
                let _ = c.entry.try_set(Some(ContinuityEntry {
                    source: src,
                    draft: cur_draft,
                    revisions: revs,
                    editing: cur_editing,
                    outstanding: cur_outstanding,
                    nav_search: cur_search,
                }));
            } else {
                let _ = c.entry.try_set(None);
            }
        });
    }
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
            NavigationTarget::CloseSettings => {
                if let Some(c) = continuity {
                    let settled = fields.live.with_untracked(|s| s.edits.settled);
                    let (src, revs) = baseline.get_untracked();
                    c.on_close_with(
                        settled,
                        src,
                        revs,
                        draft.get_untracked(),
                        outstanding.get_untracked(),
                    );
                }
                close_cb();
            }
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
                s.connected && !s.reconnecting,
                s.providers
                    .iter()
                    .map(channel::identity)
                    .collect::<Vec<_>>(),
                s.settings_domain_errors.get("providers").cloned(),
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

    let locale_init = Locale::from_code(&snapshot.with_untracked(|s| s.locale.clone()));
    let zh_init = locale_init.is_zh();
    let strings_init = crate::ui::i18n::UiStrings::for_locale(locale_init);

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
    // Depend on the transition into/out of readiness, not every update to
    // the settings snapshot. In particular, a focused recorder stays mounted.
    let loading = computed(move || {
        let section = active_section.get();
        fields.live.with(|s| readiness::status(s, section))
    });
    let error_strip = dynamic(move || {
        let raw_error = fields.error.get();
        let current_sec = active_section.get();
        let providers_empty = fields.live.with(|s| s.providers.is_empty());
        let (error, retry_target, dismiss_mode) = fields.live.with(|s| {
            let pref_failure = s.edits.preference_failure.as_ref();
            let pref_owns_raw = s.edits.owns_command_error(raw_error.as_deref());
            let provider_owns_raw = s.edits.owns_provider_error(raw_error.as_deref());
            if let Some(f) = pref_failure
                && is_preference_error_section(current_sec, f)
            {
                let mode = if raw_error.as_deref() == Some(f.message.as_str()) {
                    ErrorBannerDismiss::Command
                } else {
                    ErrorBannerDismiss::PreferenceOnly
                };
                let target = f.can_retry(s).then_some((f.source, f.op));
                return (Some(f.message.clone()), target, mode);
            }
            if current_sec == SettingsSection::Providers {
                if let Some(msg) = s.edits.provider_error.as_ref() {
                    let mode = if raw_error.as_deref() == Some(msg.as_str()) {
                        ErrorBannerDismiss::Command
                    } else {
                        ErrorBannerDismiss::ProviderOnly
                    };
                    return (Some(msg.clone()), None, mode);
                }
                if !pref_owns_raw {
                    return (raw_error.clone(), None, ErrorBannerDismiss::Command);
                }
                return (None, None, ErrorBannerDismiss::Command);
            }
            if !pref_owns_raw && !provider_owns_raw {
                return (raw_error.clone(), None, ErrorBannerDismiss::Command);
            }
            (None, None, ErrorBannerDismiss::Command)
        });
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
        if let Some(msg) = error {
            let dispatch_dismiss = use_context::<super::shell_wave4::SettingsDispatch>();
            let dispatch_refresh = dispatch_dismiss.clone();
            let copy_bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
            let dismiss_bridge = copy_bridge.clone();
            let retry_bridge = copy_bridge.clone();
            let copy_msg = msg.clone();
            let retry_commit = commit_retry.clone();
            let retry_theme = theme_retry.clone();
            let can_retry = retry_target.is_some();
            let action_label = if can_retry {
                strings_init.action_retry
            } else {
                strings_init.refresh_action
            };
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
                        .bg(move || theme.get().palette().paper_raised)
                        .child(
                            view().flex_1().min_w_0().child(
                                text(msg)
                                    .text_color(move || theme.get().palette().state_danger)
                                    .text_size(px(12.)),
                            ),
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
                        .child(secondary_button(theme, action_label, None, move || {
                            if let Some((expected_source, expected_op)) = retry_target {
                                let taken = retry_bridge.as_ref().and_then(|b| {
                                    let mut next = None;
                                    b.update_snapshot(|s| {
                                        next = crate::state_wave4::edits::take_retry_intent(
                                            s,
                                            expected_source,
                                            expected_op,
                                        );
                                    });
                                    next
                                });
                                if let Some(intent) = taken {
                                    if let Some(mode) = intent.changes.iter().find_map(|c| {
                                        if c.field == "appearance.mode"
                                            && let peer_contract::params::PreferenceAction::Set(
                                                peer_contract::params::AppearancePreference::Text(
                                                    ref val,
                                                ),
                                            ) = c.change
                                        {
                                            return Some(match val.as_str() {
                                                "dark" => crate::rpc::SettingsAppearanceMode::Dark,
                                                "light" => {
                                                    crate::rpc::SettingsAppearanceMode::Light
                                                }
                                                _ => crate::rpc::SettingsAppearanceMode::System,
                                            });
                                        }
                                        None
                                    }) {
                                        retry_theme(mode);
                                    }
                                    outstanding.set(Some(intent.operation));
                                    retry_commit(intent);
                                }
                            } else if let Some(ref d) = dispatch_refresh {
                                (d.0)(crate::state::AppCommand::RefreshSettings);
                            }
                        }))
                        .when_some(dispatch_dismiss, |v, d| {
                            v.child(crate::ui::controls::icon_button(
                                theme,
                                crate::ui::icons::PeerIconName::Close,
                                12.0,
                                24.0,
                                if zh_init { "关闭提示" } else { "Dismiss" },
                                || false,
                                move || match (dismiss_mode, dismiss_bridge.as_ref()) {
                                    (ErrorBannerDismiss::PreferenceOnly, Some(b)) => {
                                        b.update_snapshot(|s| {
                                            let settled = s.edits.settled;
                                            s.edits.failed.retain(|_, op| *op > settled);
                                            s.edits.preference_failure = None;
                                        });
                                    }
                                    (ErrorBannerDismiss::ProviderOnly, Some(b)) => {
                                        b.update_snapshot(|s| {
                                            s.edits.provider_error = None;
                                        });
                                    }
                                    _ => (d.0)(crate::state::AppCommand::DismissCommandError),
                                },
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
                        .bg(move || theme.get().palette().paper_raised)
                        .child(
                            view().flex_1().min_w_0().child(
                                text(dom_msg)
                                    .text_color(move || theme.get().palette().state_warn)
                                    .text_size(px(12.)),
                            ),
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
                                strings_init.refresh_action,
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

                            if let Some(status) = loading.get() {
                                return readiness::notice(theme, zh, status);
                            }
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
                                SettingsSection::Appearance => nsh_core::element::untracked(|| {
                                    appearance_settings_view(
                                        theme,
                                        glass_opacity,
                                        slider_pending,
                                        fields.live,
                                        zh,
                                        draft,
                                        editing,
                                        Rc::clone(&cbs_content.on_set_theme),
                                        save.clone(),
                                    )
                                }),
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
                                SettingsSection::Shortcuts => nsh_core::element::untracked(|| {
                                    shortcuts_settings_view(
                                        theme,
                                        zh,
                                        draft,
                                        editing,
                                        recording_shortcut,
                                        save.clone(),
                                    )
                                }),
                                SettingsSection::Runtimes => {
                                    let to_providers = Rc::clone(&open_providers_req);
                                    let provider_models: usize = model_count.get();
                                    let directory = fields.directory.get();
                                    let expected = routing_revision.get();
                                    nsh_core::element::untracked(|| {
                                        runtimes_settings_view(
                                            theme,
                                            zh,
                                            directory,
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
                                    })
                                }
                                SettingsSection::Providers => nsh_core::element::untracked(|| {
                                    providers_settings_view(
                                        theme,
                                        zh,
                                        snap.providers,
                                        snap.oauth_session,
                                        airspace,
                                        webview_available_override,
                                        ProvidersCallbacks {
                                            on_save_provider: Rc::clone(
                                                &cbs_content.on_save_provider,
                                            ),
                                            on_remove_provider: Rc::clone(
                                                &cbs_content.on_remove_provider,
                                            ),
                                            on_test_provider: Rc::clone(
                                                &cbs_content.on_test_provider,
                                            ),
                                            on_add_model: Rc::clone(
                                                &cbs_content.on_add_provider_model,
                                            ),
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
                                            on_cancel_oauth: Rc::clone(
                                                &cbs_content.on_cancel_oauth,
                                            ),
                                            on_save_budget: Rc::clone(&cbs_content.on_save_budget),
                                        },
                                    )
                                }),
                                SettingsSection::Usage => nsh_core::element::untracked(|| {
                                    usage_settings_view(
                                        theme,
                                        zh,
                                        computed(move || {
                                            fields.live.with(|s| s.usage_state.clone())
                                        }),
                                        snap.bots
                                            .iter()
                                            .map(|b| {
                                                (b.bot_id.clone(), b.profile.display_name.clone())
                                            })
                                            .collect(),
                                        snap.settings_state.sync_runtime_quotas,
                                        Rc::clone(&cbs_content.on_toggle_sync_quotas),
                                    )
                                }),
                                SettingsSection::Rules => nsh_core::element::untracked(|| {
                                    security_settings_view(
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
                                                        let permissions = permissions.clone();
                                                        view().child(dynamic(move || {
                                                            let cb = cb.clone();
                                                            super::fda_guide::fda_drag_guide_card(
                                                                &permissions,
                                                                theme.get(),
                                                                zh,
                                                                false,
                                                                move |a| cb(a),
                                                            )
                                                        }))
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
                                    )
                                }),
                                SettingsSection::Remote => nsh_core::element::untracked(|| {
                                    remote_settings_view(
                                        theme,
                                        zh,
                                        snap.remote_access,
                                        dirty,
                                        RemoteAccessCallbacks {
                                            on_update_config: Rc::clone(
                                                &cbs_content.on_update_remote,
                                            ),
                                            on_create_pairing: Rc::clone(
                                                &cbs_content.on_create_pairing,
                                            ),
                                            on_revoke_device: Rc::clone(
                                                &cbs_content.on_revoke_remote_device,
                                            ),
                                        },
                                    )
                                }),
                                SettingsSection::Updates => nsh_core::element::untracked(|| {
                                    updates_settings_view(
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
                                            on_check_updates: Rc::clone(
                                                &cbs_content.on_check_updates,
                                            ),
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
                                    )
                                }),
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
            let (saved, saved_domain) = fields
                .live
                .with(|s| (s.settings_saved, s.edits.saved_domain));
            let sec = active_section.get();
            let domain_matches = match saved_domain {
                Some(crate::state_wave4::edits::SavedDomain::Preferences) => matches!(
                    sec,
                    SettingsSection::General
                        | SettingsSection::Appearance
                        | SettingsSection::Instructions
                        | SettingsSection::Shortcuts
                        | SettingsSection::Rules
                ),
                Some(crate::state_wave4::edits::SavedDomain::Providers) => {
                    sec == SettingsSection::Providers
                }
                Some(crate::state_wave4::edits::SavedDomain::Other) | None => true,
            };
            let mut feedback = view()
                .absolute()
                .top(px(32.))
                .right(px(36.))
                .rounded(px(crate::ui::theme::RADIUS_SHEET))
                .overflow_hidden()
                .pointer_events(nsh_core::PointerEvents::None);
            if domain_matches
                && (sec != SettingsSection::Providers || !channel_draft.dirty())
                && outstanding.get().is_none()
                && !editing.get()
                && let Some(left) = saved
                    .filter(|t| *t >= opened)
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
                                    .text_color(move || theme.get().palette().graphite_soft),
                            ),
                        )
                    },
                ));
            }
            feedback
        }))
}

#[cfg(test)]
mod r45_settings_banner_tests;
