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
        on_start_oauth: Rc::new(|_, _, _, _| {}),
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

#[test]
fn settings_error_banner_distinguishes_safe_retry_from_refresh_only() {
    use crate::state_wave4::edits::{FailureKind, Intent, PreferenceFailure, Source};

    static NEXT_SNAP: std::sync::Mutex<Option<RuntimeSnapshot>> = std::sync::Mutex::new(None);

    #[component]
    fn BannerHarness() -> impl IntoElement {
        let snap = NEXT_SNAP.lock().unwrap().take().unwrap();
        let theme = signal(FrostTheme::Paper);
        let glass = signal(72u8);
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

    let run_case = |kind: FailureKind| -> String {
        let source = Source {
            client: 1,
            connection: 1,
            generation: 1,
            attachment: 0,
        };
        let rev =
            std::collections::BTreeMap::from([("appearance.mode".to_owned(), "rev-1".to_owned())]);
        let mut orig = Intent::new(source);
        orig.push(&rev, "appearance.mode", serde_json::json!("dark"));
        let mut snap = RuntimeSnapshot {
            locale: "zh-CN".into(),
            connected: true,
            command_error: Some("测试失败消息".into()),
            ..Default::default()
        };
        snap.edits.source = source;
        snap.edits.preference_capability =
            crate::state_wave4::edits::PreferenceCapability::Conditional;
        snap.edits.revisions = rev;
        snap.edits.preference_failure = Some(PreferenceFailure {
            op: orig.operation,
            kind,
            source,
            fields: orig.keys(),
            message: "测试失败消息".into(),
            retry: (kind == FailureKind::TransientNotWritten).then(|| Box::new(orig)),
        });
        *NEXT_SNAP.lock().unwrap() = Some(snap);

        let root = nsh_testing::windowed_root::<BannerHarness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
            .unwrap();
        app.wait_for("id:settings-error-banner").unwrap();
        app.screen().texts().join(" ")
    };

    for non_retryable in [
        FailureKind::Conflict,
        FailureKind::InvalidInput,
        FailureKind::Unsupported,
        FailureKind::Unauthorized,
        FailureKind::Unknown,
    ] {
        let txt = run_case(non_retryable);
        assert!(
            txt.contains("刷新状态") && !txt.contains("重试"),
            "{non_retryable:?} banner must offer refresh-only, got: {txt}"
        );
    }
    let retryable_txt = run_case(FailureKind::TransientNotWritten);
    assert!(
        retryable_txt.contains("重试"),
        "TransientNotWritten on valid live source must offer safe retry, got: {retryable_txt}"
    );
}

#[test]
fn preserve_failed_draft_fields_keeps_text_and_non_mode_controls_but_aligns_mode_and_switches() {
    use crate::rpc::{AppearanceDiffStyle, SettingsAppearanceMode, ShortcutBinding};
    use crate::state_wave4::edits::{FailureKind, PreferenceFailure, Source};

    let saved_ambient = crate::ui::ambient::STYLES
        .iter()
        .position(|style| *style == "frost")
        .expect("frost ambient style must exist in ui::ambient::STYLES");
    let draft_ambient = crate::ui::ambient::STYLES
        .iter()
        .position(|style| *style == "sky")
        .expect("sky ambient style must exist in ui::ambient::STYLES");
    assert_ne!(saved_ambient, draft_ambient);

    let source = Source {
        client: 1,
        connection: 1,
        generation: 1,
        attachment: 0,
    };
    let saved = FullSettingsState {
        appearance_mode: SettingsAppearanceMode::Light,
        diff_style: AppearanceDiffStyle::Unified,
        chat_ambient_style: saved_ambient,
        chat_ambient_flow: true,
        glass_opacity: 72,
        body_font_size: 14,
        code_font_size: 13,
        reply_language: "auto".into(),
        git_branch_prefix: "base/".into(),
        default_worktree_base: "main".into(),
        system_instructions: "saved".into(),
        memory_auto_organize: true,
        memory_preference_learning: true,
        shortcuts: vec![ShortcutBinding {
            id: "toggle_theme".into(),
            label_zh: "切换主题".into(),
            label_en: "Toggle Theme".into(),
            accelerator: "CmdOrCtrl+Shift+T".into(),
            default_accelerator: "CmdOrCtrl+Shift+T".into(),
            category: "global".into(),
        }],
        ..Default::default()
    };
    let cur = FullSettingsState {
        appearance_mode: SettingsAppearanceMode::Dark,
        diff_style: AppearanceDiffStyle::Split,
        chat_ambient_style: draft_ambient,
        chat_ambient_flow: false,
        glass_opacity: 85,
        body_font_size: 16,
        code_font_size: 15,
        reply_language: "en".into(),
        git_branch_prefix: "draft/".into(),
        default_worktree_base: "develop".into(),
        system_instructions: "unsaved prompt".into(),
        memory_auto_organize: false,
        memory_preference_learning: false,
        shortcuts: vec![ShortcutBinding {
            id: "toggle_theme".into(),
            label_zh: "切换主题".into(),
            label_en: "Toggle Theme".into(),
            accelerator: "CmdOrCtrl+Alt+T".into(),
            default_accelerator: "CmdOrCtrl+Shift+T".into(),
            category: "global".into(),
        }],
        ..Default::default()
    };

    // Disconnect/reconnect failure tracked via preference_failure.fields (even with empty `failed` map).
    let pref_failure = PreferenceFailure {
        op: 7,
        kind: FailureKind::Unknown,
        source,
        fields: vec![
            "git.branchPrefix".into(),
            "git.defaultWorktreeBase".into(),
            "systemInstructions".into(),
            "appearance.diffStyle".into(),
            "appearance.chatAmbientStyle".into(),
            "appearance.glassOpacity".into(),
            "appearance.bodyFontSize".into(),
            "appearance.codeFontSize".into(),
            "replyLanguage".into(),
            "shortcuts.toggle_theme".into(),
            "appearance.mode".into(),
            "appearance.chatAmbientFlow".into(),
            "autoCurate".into(),
            "learn".into(),
        ],
        message: "unknown".into(),
        retry: None,
    };
    let preserved = preserve_failed_draft_fields(
        saved.clone(),
        &cur,
        &std::collections::BTreeMap::new(),
        Some(&pref_failure),
        source,
    );
    assert_eq!(preserved.git_branch_prefix, "draft/");
    assert_eq!(preserved.default_worktree_base, "develop");
    assert_eq!(preserved.system_instructions, "unsaved prompt");
    assert_eq!(preserved.diff_style, AppearanceDiffStyle::Split);
    assert_eq!(preserved.chat_ambient_style, draft_ambient);
    assert_eq!(preserved.glass_opacity, 85);
    assert_eq!(preserved.body_font_size, 16);
    assert_eq!(preserved.code_font_size, 15);
    assert_eq!(preserved.reply_language, "en");
    assert_eq!(preserved.shortcuts[0].accelerator, "CmdOrCtrl+Alt+T");
    // appearance.mode and boolean switches stay aligned with confirmed saved state.
    assert_eq!(preserved.appearance_mode, SettingsAppearanceMode::Light);
    assert!(preserved.chat_ambient_flow);
    assert!(preserved.memory_auto_organize);
    assert!(preserved.memory_preference_learning);

    // Different client source must NOT inherit old client's failed draft.
    let other_source = Source {
        client: 2,
        ..source
    };
    let isolated = preserve_failed_draft_fields(
        saved.clone(),
        &cur,
        &std::collections::BTreeMap::new(),
        Some(&pref_failure),
        other_source,
    );
    assert_eq!(isolated.git_branch_prefix, "base/");
    assert_eq!(isolated.system_instructions, "saved");
    assert_eq!(isolated.chat_ambient_style, saved_ambient);
}

#[test]
fn settings_error_banner_and_saved_toast_are_domain_scoped_and_mount_gated() {
    use crate::state_wave4::edits::{FailureKind, PreferenceFailure, SavedDomain, Source};

    static NEXT_CASE: std::sync::Mutex<Option<(RuntimeSnapshot, SettingsSection)>> =
        std::sync::Mutex::new(None);

    #[component]
    fn ScopedHarness() -> impl IntoElement {
        let (snap, sec) = NEXT_CASE.lock().unwrap().take().unwrap();
        let theme = signal(FrostTheme::Paper);
        let glass = signal(72u8);
        let fields = crate::ui::runtime_fields::RuntimeFields::new(&snap);
        let snapshot = signal(snap);
        provide_context(fields);
        provide_context(crate::ui::controls::NoticeBus::new());
        provide_context(crate::state::RuntimeBridge::new_isolated());
        let active = signal(sec);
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

    let render = |snap: RuntimeSnapshot, sec: SettingsSection| -> (bool, String) {
        *NEXT_CASE.lock().unwrap() = Some((snap, sec));
        let root = nsh_testing::windowed_root::<ScopedHarness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
            .unwrap();
        let nodes = app.screen().layout_nodes();
        let has_banner = nodes
            .iter()
            .any(|n| n.test_id.as_deref() == Some("settings-error-banner"));
        let texts = app.screen().texts().join(" ");
        (has_banner, texts)
    };

    let source = Source {
        client: 1,
        connection: 1,
        generation: 1,
        attachment: 0,
    };
    let mut snap = RuntimeSnapshot {
        locale: "zh-CN".into(),
        connected: true,
        command_error: Some("偏好保存失败".into()),
        // Pre-mount settings_saved (from before Settings reopened) must never flash "已保存".
        settings_saved: Some(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(50))
                .unwrap_or_else(std::time::Instant::now),
        ),
        ..Default::default()
    };
    snap.edits.source = source;
    snap.edits.saved_domain = Some(SavedDomain::Preferences);
    snap.edits.preference_failure = Some(PreferenceFailure {
        op: 1,
        kind: FailureKind::Conflict,
        source,
        fields: vec!["appearance.mode".into()],
        message: "偏好保存失败".into(),
        retry: None,
    });

    // Preference error shows on Appearance, NOT on Providers or Usage, and stale saved toast stays hidden.
    let (app_banner, app_txt) = render(snap.clone(), SettingsSection::Appearance);
    assert!(app_banner && app_txt.contains("偏好保存失败"), "{app_txt}");
    assert!(
        !app_txt.contains("已保存"),
        "pre-mount settings_saved must not flash after reopen: {app_txt}"
    );

    let (prov_banner, prov_txt) = render(snap.clone(), SettingsSection::Providers);
    assert!(
        !prov_banner && !prov_txt.contains("偏好保存失败"),
        "preference failure must not pollute Providers: {prov_txt}"
    );

    let (usage_banner, usage_txt) = render(snap.clone(), SettingsSection::Usage);
    assert!(
        !usage_banner && !usage_txt.contains("偏好保存失败"),
        "preference failure must not pollute Usage: {usage_txt}"
    );

    // Dual-domain errors: Providers shows provider_error, Appearance shows preference_failure.
    snap.edits.provider_error = Some("供应商保存冲突".into());
    let (prov_dual, prov_dual_txt) = render(snap.clone(), SettingsSection::Providers);
    assert!(
        prov_dual
            && prov_dual_txt.contains("供应商保存冲突")
            && !prov_dual_txt.contains("偏好保存失败"),
        "{prov_dual_txt}"
    );
    let (app_dual, app_dual_txt) = render(snap, SettingsSection::Appearance);
    assert!(
        app_dual
            && app_dual_txt.contains("偏好保存失败")
            && !app_dual_txt.contains("供应商保存冲突"),
        "{app_dual_txt}"
    );
}

#[test]
fn settings_usage_updates_and_instructions_switches_survive_theme_flip_and_draft_sync() {
    use crate::rpc::usage::NativeCosts;
    use crate::rpc::{
        QuotaChannelCard, QuotaHealth, QuotaWindowItem, UpdateChannelPreference, UsageHeatmapCell,
    };
    use crate::updater::UpdaterPhase;
    use nsh_core::Color;
    use std::time::{Duration, SystemTime};

    #[component]
    fn SyncAndThemeHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let glass = signal(72u8);
        let mut snap = RuntimeSnapshot {
            locale: "zh-CN".into(),
            connected: true,
            ..Default::default()
        };
        snap.settings_state.memory_auto_organize = true;
        snap.settings_state.memory_preference_learning = false;
        snap.settings_state.reply_language = "zh-CN".into();
        snap.settings_state.system_instructions = "Saved baseline instructions".into();
        snap.usage_state.channels = vec![QuotaChannelCard {
            id: "codex".into(),
            name: "Codex CLI".into(),
            channel_id: "codex".into(),
            runtime_kind: "codex".into(),
            plan_tier: Some("Pro".into()),
            freshness: "live".into(),
            effective_availability_pct: Some(36),
            balance_display: None,
            currency: "USD".into(),
            health: QuotaHealth::Ok,
            summary_line: "剩余 36%".into(),
            windows: vec![QuotaWindowItem {
                id: "5h".into(),
                label: "5h".into(),
                window_kind: "rolling".into(),
                remaining_pct: Some(36),
                reset_countdown: "3h".into(),
                reset_at_iso: None,
                detail_note: None,
                health: QuotaHealth::Ok,
                is_bottleneck: true,
            }],
        }];
        snap.usage_state.heatmap = vec![UsageHeatmapCell {
            date: "2026-12-24".into(),
            level: 3,
            calls: 12,
            total_tokens: 24_000,
            cost: NativeCosts::usd(210),
            priced: true,
        }];
        snap.update_center.current_version = "0.1.0".into();
        snap.update_center.channel = UpdateChannelPreference::Beta;
        snap.update_center.latest_version = Some("0.1.1".into());
        snap.update_center.release_notes = "Signed delta release notes".into();
        snap.updater_state.phase = UpdaterPhase::Available;
        snap.updater_state.available_version = Some("0.1.1".into());
        snap.updater_state.signature_verified = true;
        snap.updater_state.delta_available = true;

        let fields = crate::ui::runtime_fields::RuntimeFields::new(&snap);
        let snapshot = signal(snap);
        provide_context(fields);
        provide_context(crate::ui::controls::NoticeBus::new());
        provide_context(crate::state::RuntimeBridge::new_isolated());
        let view_mode = signal(crate::state::ShellViewMode::SettingsCenter);
        let continuity = SettingsContinuity::new(view_mode);
        provide_context(continuity);
        let active = signal(SettingsSection::Instructions);
        let locate_git = signal(false);
        let recording = signal(false);
        let airspace = OverlayAirspaceCoordinator::new();
        view()
            .w_full()
            .h_full()
            .child(settings_center_view(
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
            .child(
                view()
                    .absolute()
                    .top(px(4.))
                    .left(px(4.))
                    .flex_row()
                    .gap(px(4.))
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "flip-theme")
                            .on_press(move || {
                                theme.update(|t| *t = t.toggle());
                            })
                            .build()
                            .test_id("r2-flip-theme-btn"),
                    )
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "goto-general")
                            .on_press(move || active.set(SettingsSection::General))
                            .build()
                            .test_id("r2-goto-general-btn"),
                    )
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "goto-usage")
                            .on_press(move || active.set(SettingsSection::Usage))
                            .build()
                            .test_id("r2-goto-usage-btn"),
                    )
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "goto-updates")
                            .on_press(move || active.set(SettingsSection::Updates))
                            .build()
                            .test_id("r2-goto-updates-btn"),
                    )
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "sync-switches")
                            .on_press(move || {
                                let mut next = snapshot.get_untracked();
                                next.settings_state.memory_auto_organize = false;
                                next.settings_state.memory_preference_learning = true;
                                fields.live.set(next.clone());
                                snapshot.set(next);
                            })
                            .build()
                            .test_id("r2-sync-switches-btn"),
                    ),
            )
    }

    let root = nsh_testing::windowed_root::<SyncAndThemeHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(960.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(960.0)))
        .unwrap();
    app.wait_for("text:个性化与记忆").unwrap();

    // 1. Instructions: verify initial switch states, external sync, and theme flip survival.
    assert!(
        app.screen()
            .accessibility_state("label:启用 >> nth=0")
            .unwrap()
            .selected,
        "initial autoCurate switch must be true"
    );
    assert!(
        !app.screen()
            .accessibility_state("label:启用 >> nth=1")
            .unwrap()
            .selected,
        "initial learn switch must be false"
    );
    app.press("id:r2-sync-switches-btn").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert!(
        !app.screen()
            .accessibility_state("label:启用 >> nth=0")
            .unwrap()
            .selected,
        "synced autoCurate switch must update to false"
    );
    assert!(
        app.screen()
            .accessibility_state("label:启用 >> nth=1")
            .unwrap()
            .selected,
        "synced learn switch must update to true"
    );
    assert_eq!(
        app.screen()
            .span_style("text:个性化与记忆 >> nth=1")
            .unwrap()
            .color,
        Color::from(FrostTheme::Paper.palette().graphite_base)
    );
    app.press("id:r2-flip-theme-btn").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(
        app.screen()
            .span_style("text:个性化与记忆 >> nth=1")
            .unwrap()
            .color,
        Color::from(FrostTheme::Obsidian.palette().graphite_base)
    );
    assert!(
        !app.screen()
            .accessibility_state("label:启用 >> nth=0")
            .unwrap()
            .selected
    );
    assert!(
        app.screen()
            .accessibility_state("label:启用 >> nth=1")
            .unwrap()
            .selected
    );

    // 2. General: picker `menu_button` recolors in place and keeps exact NodeId across theme flip.
    app.press("id:r2-goto-general-btn").unwrap();
    app.wait_for("label:中文 >> nth=0").unwrap();
    let lang_picker_id = app.screen().id("label:中文 >> nth=0").unwrap();
    assert_eq!(
        app.screen()
            .view_style("label:中文 >> nth=0")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Obsidian.palette().control_fill).0)
    );
    app.press("id:r2-flip-theme-btn").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(
        app.screen().id("label:中文 >> nth=0").unwrap(),
        lang_picker_id
    );
    assert_eq!(
        app.screen()
            .view_style("label:中文 >> nth=0")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Paper.palette().control_fill).0)
    );

    // 3. Usage (non-empty quota card + heatmap + local logs `menu_button`):
    //    zero NodeId churn & full recoloring across Paper -> Obsidian.
    app.press("id:r2-goto-usage-btn").unwrap();
    app.wait_for("label:本机日志来源").unwrap();
    app.wait_for("id:quota-card-codex").unwrap();
    app.wait_for("id:usage-heatmap-detail-strip").unwrap();
    let logs_btn_id = app.screen().id("label:本机日志来源").unwrap();
    let quota_card_id = app.screen().id("id:quota-card-codex").unwrap();
    let heat_strip_id = app.screen().id("id:usage-heatmap-detail-strip").unwrap();
    assert_eq!(
        app.screen()
            .view_style("label:本机日志来源")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Paper.palette().control_fill).0)
    );
    assert_eq!(
        app.screen().span_style("text:本机日志来源").unwrap().color,
        Color::from(FrostTheme::Paper.palette().graphite_base)
    );
    assert_eq!(
        app.screen()
            .view_style("id:quota-card-codex")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Paper.palette().paper_raised).0)
    );
    assert_eq!(
        app.screen()
            .view_style("id:usage-heatmap-detail-strip")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Paper.palette().paper_sunken).0)
    );
    app.press("id:r2-flip-theme-btn").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(app.screen().id("label:本机日志来源").unwrap(), logs_btn_id);
    assert_eq!(
        app.screen().id("id:quota-card-codex").unwrap(),
        quota_card_id
    );
    assert_eq!(
        app.screen().id("id:usage-heatmap-detail-strip").unwrap(),
        heat_strip_id
    );
    assert_eq!(
        app.screen()
            .view_style("label:本机日志来源")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Obsidian.palette().control_fill).0)
    );
    assert_eq!(
        app.screen().span_style("text:本机日志来源").unwrap().color,
        Color::from(FrostTheme::Obsidian.palette().graphite_base)
    );
    assert_eq!(
        app.screen()
            .view_style("id:quota-card-codex")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Obsidian.palette().paper_raised).0)
    );
    assert_eq!(
        app.screen()
            .view_style("id:usage-heatmap-detail-strip")
            .unwrap()
            .unwrap()
            .background_color,
        Some(Color::from(FrostTheme::Obsidian.palette().paper_sunken).0)
    );

    // 4. Updates (non-empty release notes & Available state): rendered colors track theme flip.
    app.press("id:r2-goto-updates-btn").unwrap();
    app.wait_for("text:Signed delta release notes").unwrap();
    assert_eq!(
        app.screen()
            .span_style("text:更新与关于 >> nth=1")
            .unwrap()
            .color,
        Color::from(FrostTheme::Obsidian.palette().graphite_base)
    );
    assert_eq!(
        app.screen()
            .span_style("text:Signed delta release notes")
            .unwrap()
            .color,
        Color::from(FrostTheme::Obsidian.palette().graphite_soft)
    );
    app.press("id:r2-flip-theme-btn").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(
        app.screen()
            .span_style("text:更新与关于 >> nth=1")
            .unwrap()
            .color,
        Color::from(FrostTheme::Paper.palette().graphite_base)
    );
    assert_eq!(
        app.screen()
            .span_style("text:Signed delta release notes")
            .unwrap()
            .color,
        Color::from(FrostTheme::Paper.palette().graphite_soft)
    );
}

#[test]
fn r4_settings_editing_and_continuity_stale_expected_blocked_on_read_failed_and_legacy() {
    use crate::state::AppCommand;
    use crate::state_wave4::{
        edits::{FailureKind, Intent, PreferenceCapability, read, refresh},
        handle_wave4_worker_command,
    };
    use peer_contract::params::{ApplyPreferencesParams, PreferenceAction, PreferenceChange};
    use peer_core_rpc::{
        CoreEngine, CoreServerConfig, LocalCoreClient, LocalCoreClientConfig, serve_connection,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, SystemTime};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().to_path_buf()),
        Default::default(),
        None,
    )
    .unwrap();

    // Seed settings.json via real CoreEngine.
    rt.block_on(async {
        let (a, b) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(a);
        tokio::spawn(serve_connection(Arc::clone(&engine), sr, sw));
        let (cr, cw) = tokio::io::split(b);
        let seed_rpc = crate::rpc::PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        );
        seed_rpc
            .update_settings_patch(serde_json::json!({ "locale": "zh-CN" }))
            .await
            .unwrap();
        let rev = read(&seed_rpc).await.unwrap().revisions;
        let _ = seed_rpc
            .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
                operation: "r4-ui-seed".into(),
                changes: vec![
                    PreferenceChange {
                        field: "appearance.mode".into(),
                        expected: rev["appearance.mode"].clone(),
                        change: PreferenceAction::Set(
                            serde_json::from_value(serde_json::json!("light")).unwrap(),
                        ),
                    },
                    PreferenceChange {
                        field: "git.branchPrefix".into(),
                        expected: rev["git.branchPrefix"].clone(),
                        change: PreferenceAction::Set(
                            serde_json::from_value(serde_json::json!("base/")).unwrap(),
                        ),
                    },
                ],
            })
            .await
            .unwrap();
    });

    let apply_sent = Arc::new(AtomicUsize::new(0));
    let read_fault: Arc<Mutex<Option<(i64, &'static str)>>> = Arc::new(Mutex::new(None));
    let rpc = rt.block_on({
        let engine = Arc::clone(&engine);
        let apply_sent = Arc::clone(&apply_sent);
        let read_fault = Arc::clone(&read_fault);
        let home_path = home.path().to_path_buf();
        async move {
            let (client_end, tap_client) = tokio::io::duplex(256 * 1024);
            let (tap_server, server_end) = tokio::io::duplex(256 * 1024);
            let (sr, sw) = tokio::io::split(server_end);
            tokio::spawn(serve_connection(engine, sr, sw));
            let (c_read, c_write) = tokio::io::split(tap_client);
            let (s_read, s_write) = tokio::io::split(tap_server);
            let c_write = Arc::new(tokio::sync::Mutex::new(c_write));
            let c_write_s2c = Arc::clone(&c_write);

            tokio::spawn(async move {
                let mut lines = BufReader::new(c_read).lines();
                let mut s_write = s_write;
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                        let method = val["method"].as_str().unwrap_or("");
                        if method == peer_contract::registry::APPLY_PREFERENCES {
                            apply_sent.fetch_add(1, Ordering::SeqCst);
                        }
                        if method == peer_contract::registry::READ_PREFERENCES {
                            let injected = *read_fault.lock().unwrap();
                            if let Some((code, msg)) = injected
                                && let Some(req_id) = val.get("id").cloned()
                            {
                                let resp = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": { "code": code, "message": msg }
                                });
                                let mut w = c_write.lock().await;
                                let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                                let _ = w.flush().await;
                                continue;
                            }
                        }
                    }
                    if s_write
                        .write_all(format!("{line}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        break;
                    }
                    let _ = s_write.flush().await;
                }
            });
            tokio::spawn(async move {
                let mut lines = BufReader::new(s_read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let mut w = c_write_s2c.lock().await;
                    if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = w.flush().await;
                }
            });
            let (cr, cw) = tokio::io::split(client_end);
            crate::rpc::PeerRpcClient::from_client(
                LocalCoreClient::connect_io(
                    cr,
                    cw,
                    LocalCoreClientConfig::new(&home_path).with_heartbeat_interval(None),
                )
                .await
                .unwrap(),
            )
        }
    });

    let bridge = crate::state::RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    rt.block_on(refresh(&rpc, &bridge));
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );

    let emitted: Arc<Mutex<Vec<Intent>>> = Arc::new(Mutex::new(Vec::new()));
    let dispatched_refresh = Arc::new(AtomicUsize::new(0));

    static R4_UI_CTX: Mutex<
        Option<(
            Arc<crate::state::RuntimeBridge>,
            Arc<Mutex<Vec<Intent>>>,
            Arc<AtomicUsize>,
        )>,
    > = Mutex::new(None);
    *R4_UI_CTX.lock().unwrap() = Some((
        Arc::clone(&bridge),
        Arc::clone(&emitted),
        Arc::clone(&dispatched_refresh),
    ));

    #[component]
    fn R4AdmissionHarness() -> impl IntoElement {
        let (bridge, emitted, dispatched_refresh) = R4_UI_CTX.lock().unwrap().take().unwrap();
        let initial = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        let glass = signal(72u8);
        let fields = crate::ui::runtime_fields::RuntimeFields::new(&initial);
        let snapshot = signal(initial);
        provide_context(fields);
        provide_context(crate::ui::controls::NoticeBus::new());
        provide_context(Arc::clone(&bridge));
        let refresh_counter = Arc::clone(&dispatched_refresh);
        provide_context(crate::ui::shell_wave4::SettingsDispatch(Rc::new(
            move |cmd| {
                if matches!(cmd, AppCommand::RefreshSettings) {
                    refresh_counter.fetch_add(1, Ordering::SeqCst);
                }
            },
        )));
        let view_mode = signal(crate::state::ShellViewMode::SettingsCenter);
        let continuity = SettingsContinuity::new(view_mode);
        provide_context(continuity);
        let active = signal(SettingsSection::General);
        let locate_git = signal(false);
        let recording = signal(false);
        let remount = signal(0u64);
        let airspace = OverlayAirspaceCoordinator::new();
        let bridge_sync = Arc::clone(&bridge);
        let mut cbs = noop_callbacks();
        let emitted_cb = Arc::clone(&emitted);
        cbs.on_save_settings = Rc::new(move |edit| {
            emitted_cb.lock().unwrap().push(edit);
        });
        view()
            .w_full()
            .h_full()
            .child(dynamic(move || {
                let _ = remount.get();
                let cbs = cbs.clone();
                nsh_core::element::untracked(move || {
                    settings_center_view(
                        theme,
                        glass,
                        snapshot,
                        active,
                        locate_git,
                        recording,
                        airspace,
                        Some(false),
                        cbs,
                    )
                })
            }))
            .child(
                view()
                    .absolute()
                    .top(px(4.))
                    .left(px(4.))
                    .flex_row()
                    .gap(px(4.))
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "sync-snap")
                            .on_press(move || {
                                let next = bridge_sync.snapshot();
                                fields.error.set(next.command_error.clone());
                                fields.live.set(next.clone());
                                snapshot.set(next);
                            })
                            .build()
                            .test_id("r4-sync-snap-btn"),
                    )
                    .child(
                        crate::ui::controls::PeerButton::ghost(theme, "remount")
                            .on_press(move || remount.update(|v| *v += 1))
                            .build()
                            .test_id("r4-remount-btn"),
                    ),
            )
    }

    let root = nsh_testing::windowed_root::<R4AdmissionHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(960.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(960.0)))
        .unwrap();
    app.wait_for("分支名前缀").unwrap();
    assert_eq!(
        app.screen().input_text("分支名前缀").unwrap(),
        Some("base/")
    );

    // Path P1 (`ui/settings/mod.rs:455` editing == true): type into git.branchPrefix, then
    // degrade same source to ReadFailed BEFORE 450ms debounce fires.
    app.type_text("分支名前缀", "keep").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    *read_fault.lock().unwrap() = Some((-32000, "R4_UI_READ_FAILED"));
    rt.block_on(refresh(&rpc, &bridge));
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::ReadFailed
    );
    assert!(bridge.snapshot().edits.revisions.is_empty());
    app.press("id:r4-sync-snap-btn").unwrap();
    app.wait(Duration::from_millis(40)).unwrap();

    // Advance clock past 450ms debounce so real settings_center_view flushes with stale baseline.
    for _ in 0..15 {
        app.wait(Duration::from_millis(40)).unwrap();
    }
    let flushed = emitted
        .lock()
        .unwrap()
        .pop()
        .expect("450ms debounce must emit intent");
    assert_eq!(flushed.changes.len(), 1);
    assert_eq!(flushed.changes[0].field, "git.branchPrefix");
    assert!(
        !flushed.changes[0].expected.is_empty(),
        "editing == true genuinely carries stale non-empty expected from baseline"
    );

    rt.block_on(handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: flushed,
        },
    ));
    assert_eq!(
        apply_sent.load(Ordering::SeqCst),
        0,
        "ReadFailed must block real 450ms auto-save intent with 0 settings.applyChanges"
    );
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    app.press("id:r4-sync-snap-btn").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    let txt_rf = app.screen().texts().join(" ");
    assert!(
        txt_rf.contains("刷新状态") && !txt_rf.contains("重试"),
        "ReadFailed banner must show refresh-only, got: {txt_rf}"
    );
    assert_eq!(
        app.screen().input_text("分支名前缀").unwrap(),
        Some("base/keep"),
        "failed draft must stay preserved after ReadFailed block"
    );

    // Path P3 (`ui/settings/mod.rs:344-348` SettingsContinuity): first restore Conditional so
    // `baseline` & `SettingsContinuity` capture non-empty `cached.revisions`, start typing so
    // `editing == true` keeps `cached.revisions` non-empty, then degrade same source to
    // LegacyUnsupported and remount while `continuity.is_open() == true`.
    *read_fault.lock().unwrap() = None;
    rt.block_on(refresh(&rpc, &bridge));
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );
    app.press("id:r4-sync-snap-btn").unwrap();
    app.wait(Duration::from_millis(40)).unwrap();
    app.type_text("分支名前缀", "x").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();

    *read_fault.lock().unwrap() = Some((-32601, "Method not found"));
    rt.block_on(refresh(&rpc, &bridge));
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::LegacyUnsupported
    );
    assert!(bridge.snapshot().edits.revisions.is_empty());
    app.press("id:r4-sync-snap-btn").unwrap();
    app.wait(Duration::from_millis(40)).unwrap();
    app.press("id:r4-remount-btn").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_eq!(
        app.screen().input_text("分支名前缀").unwrap(),
        Some("base/keepx"),
        "SettingsContinuity remount must preserve active text draft"
    );
    for _ in 0..15 {
        app.wait(Duration::from_millis(40)).unwrap();
    }
    let legacy_edit = emitted
        .lock()
        .unwrap()
        .pop()
        .expect("remounted editing draft must flush via SettingsContinuity");
    assert_eq!(legacy_edit.changes.len(), 1);
    assert_eq!(legacy_edit.changes[0].field, "git.branchPrefix");
    assert!(
        !legacy_edit.changes[0].expected.is_empty(),
        "SettingsContinuity L344-348 genuinely restores non-empty cached.revisions when initial_revisions is empty"
    );
    rt.block_on(handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: legacy_edit,
        },
    ));
    assert_eq!(
        apply_sent.load(Ordering::SeqCst),
        0,
        "LegacyUnsupported after SettingsContinuity remount must send 0 writes"
    );
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unsupported)
    );
    app.press("id:r4-sync-snap-btn").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    let txt_leg = app.screen().texts().join(" ");
    assert!(
        txt_leg.contains("刷新状态") && !txt_leg.contains("重试"),
        "LegacyUnsupported banner must show refresh-only, got: {txt_leg}"
    );
    assert_eq!(
        app.screen().input_text("分支名前缀").unwrap(),
        Some("base/keepx"),
        "failed draft must stay preserved after LegacyUnsupported block"
    );

    // Positive recovery via Refresh -> 0 auto-writes -> explicit edit commits exactly once.
    *read_fault.lock().unwrap() = None;
    app.press("刷新状态").unwrap();
    app.wait(Duration::from_millis(40)).unwrap();
    assert!(dispatched_refresh.load(Ordering::SeqCst) >= 1);
    rt.block_on(refresh(&rpc, &bridge));
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert_eq!(
        apply_sent.load(Ordering::SeqCst),
        0,
        "refresh recovery must not auto-write"
    );
    app.press("id:r4-sync-snap-btn").unwrap();
    app.wait(Duration::from_millis(40)).unwrap();

    app.type_text("分支名前缀", "2").unwrap();
    for _ in 0..15 {
        app.wait(Duration::from_millis(40)).unwrap();
    }
    let recovered_edit = emitted
        .lock()
        .unwrap()
        .pop()
        .expect("explicit edit after recovery must emit");
    rt.block_on(handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: recovered_edit,
        },
    ));
    assert_eq!(apply_sent.load(Ordering::SeqCst), 1);
    assert!(bridge.snapshot().settings_saved.is_some());
    let raw_final: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(raw_final["git"]["branchPrefix"], "base/keepx2");
}

#[test]
fn r5_settings_banner_conditional_retry_positive_and_unknown_nonempty_rejected() {
    // Paired Conditional positive case + explicit Unknown non-empty revisions negative case.
    // Preserves frozen `settings_error_banner_distinguishes_safe_retry_from_refresh_only`
    // verbatim while verifying banner visibility matches `edits::write` admission.
    use crate::state_wave4::edits::{
        FailureKind, Intent, PreferenceCapability, PreferenceFailure, Source,
    };

    static NEXT_R5_BANNER: std::sync::Mutex<Option<RuntimeSnapshot>> = std::sync::Mutex::new(None);

    #[component]
    fn R5BannerHarness() -> impl IntoElement {
        let snap = NEXT_R5_BANNER.lock().unwrap().take().unwrap();
        let theme = signal(FrostTheme::Paper);
        let glass = signal(72u8);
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

    let run_case = |capability: PreferenceCapability, kind: FailureKind| -> String {
        let source = Source {
            client: 1,
            connection: 1,
            generation: 1,
            attachment: 0,
        };
        let rev =
            std::collections::BTreeMap::from([("appearance.mode".to_owned(), "rev-1".to_owned())]);
        let mut orig = Intent::new(source);
        orig.push(&rev, "appearance.mode", serde_json::json!("dark"));
        let mut snap = RuntimeSnapshot {
            locale: "zh-CN".into(),
            connected: true,
            command_error: Some("测试失败消息".into()),
            ..Default::default()
        };
        snap.edits.source = source;
        snap.edits.revisions = rev;
        snap.edits.preference_capability = capability;
        snap.edits.preference_failure = Some(PreferenceFailure {
            op: orig.operation,
            kind,
            source,
            fields: orig.keys(),
            message: "测试失败消息".into(),
            retry: (kind == FailureKind::TransientNotWritten).then(|| Box::new(orig)),
        });
        *NEXT_R5_BANNER.lock().unwrap() = Some(snap);

        let root = nsh_testing::windowed_root::<R5BannerHarness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(1280.0), px(860.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1280.0), px(860.0)))
            .unwrap();
        app.wait_for("id:settings-error-banner").unwrap();
        app.screen().texts().join(" ")
    };

    for non_retryable in [
        FailureKind::Conflict,
        FailureKind::InvalidInput,
        FailureKind::Unsupported,
        FailureKind::Unauthorized,
        FailureKind::Unknown,
    ] {
        let txt = run_case(PreferenceCapability::Conditional, non_retryable);
        assert!(
            txt.contains("刷新状态") && !txt.contains("重试"),
            "Conditional + {non_retryable:?} banner must offer refresh-only, got: {txt}"
        );
    }

    let cond_retry = run_case(
        PreferenceCapability::Conditional,
        FailureKind::TransientNotWritten,
    );
    assert!(
        cond_retry.contains("重试"),
        "Conditional + TransientNotWritten with matching rev must offer safe retry, got: {cond_retry}"
    );

    for blocked_cap in [
        PreferenceCapability::Unknown,
        PreferenceCapability::ReadFailed,
        PreferenceCapability::LegacyUnsupported,
        PreferenceCapability::Unauthorized,
    ] {
        let txt = run_case(blocked_cap, FailureKind::TransientNotWritten);
        assert!(
            txt.contains("刷新状态") && !txt.contains("重试"),
            "{blocked_cap:?} with non-empty revisions must NEVER offer retry, got: {txt}"
        );
    }
}

#[test]
fn r5_toggle_theme_real_shell_preference_tx_order_external_advance_and_read_failed_recovery() {
    // Mounts REAL `peer_shell_with_bridge` (`ui/shell.rs:1026-1045` `AppCommand::ToggleTheme`
    // -> `edits::theme_intent` -> `send_worker_command`) + `bridge.test_worker()` routed
    // through a serial `preference_tx` consumer (local mirror of `state.rs:2052-2059, 3165-3179`;
    // does not launch a real daemon socket) against a real tapped duplex `CoreEngine`.
    use crate::state::AppCommand;
    use crate::state_wave4::{
        edits::{FailureKind, PreferenceCapability, read, refresh, theme_intent},
        handle_wave4_worker_command,
    };
    use peer_contract::params::{ApplyPreferencesParams, PreferenceAction, PreferenceChange};
    use peer_core_rpc::{
        CoreEngine, CoreServerConfig, LocalCoreClient, LocalCoreClientConfig, serve_connection,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant, SystemTime};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().to_path_buf()),
        Default::default(),
        None,
    )
    .unwrap();

    rt.block_on(async {
        let (a, b) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(a);
        tokio::spawn(serve_connection(Arc::clone(&engine), sr, sw));
        let (cr, cw) = tokio::io::split(b);
        let seed_rpc = crate::rpc::PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        );
        seed_rpc
            .update_settings_patch(serde_json::json!({ "locale": "zh-CN" }))
            .await
            .unwrap();
        let rev = read(&seed_rpc).await.unwrap().revisions;
        let _ = seed_rpc
            .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
                operation: "r5-shell-seed".into(),
                changes: vec![
                    PreferenceChange {
                        field: "appearance.mode".into(),
                        expected: rev["appearance.mode"].clone(),
                        change: PreferenceAction::Set(
                            serde_json::from_value(serde_json::json!("light")).unwrap(),
                        ),
                    },
                    PreferenceChange {
                        field: "git.branchPrefix".into(),
                        expected: rev["git.branchPrefix"].clone(),
                        change: PreferenceAction::Set(
                            serde_json::from_value(serde_json::json!("base/")).unwrap(),
                        ),
                    },
                ],
            })
            .await
            .unwrap();
    });

    let apply_requests: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let apply_receipts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let read_fault: Arc<Mutex<Option<(i64, &'static str)>>> = Arc::new(Mutex::new(None));
    let rpc = rt.block_on({
        let engine = Arc::clone(&engine);
        let apply_requests = Arc::clone(&apply_requests);
        let apply_receipts = Arc::clone(&apply_receipts);
        let read_fault = Arc::clone(&read_fault);
        let home_path = home.path().to_path_buf();
        async move {
            let (client_end, tap_client) = tokio::io::duplex(256 * 1024);
            let (tap_server, server_end) = tokio::io::duplex(256 * 1024);
            let (sr, sw) = tokio::io::split(server_end);
            tokio::spawn(serve_connection(engine, sr, sw));
            let (c_read, c_write) = tokio::io::split(tap_client);
            let (s_read, mut s_write) = tokio::io::split(tap_server);
            let c_write = Arc::new(tokio::sync::Mutex::new(c_write));
            let c_write_s2c = Arc::clone(&c_write);
            let pending_apply: Arc<Mutex<std::collections::HashSet<serde_json::Value>>> =
                Arc::new(Mutex::new(std::collections::HashSet::new()));
            let pending_s2c = Arc::clone(&pending_apply);

            tokio::spawn(async move {
                let mut lines = BufReader::new(c_read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                        let method = val["method"].as_str().unwrap_or("");
                        if method == peer_contract::registry::APPLY_PREFERENCES {
                            if let Some(id) = val.get("id").cloned() {
                                pending_apply.lock().unwrap().insert(id);
                            }
                            let field = val
                                .pointer("/params/changes/0/field")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let value = val
                                .pointer("/params/changes/0/change/value")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            apply_requests.lock().unwrap().push((field, value));
                        }
                        if method == peer_contract::registry::READ_PREFERENCES {
                            let injected = *read_fault.lock().unwrap();
                            if let Some((code, msg)) = injected
                                && let Some(req_id) = val.get("id").cloned()
                            {
                                let resp = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": { "code": code, "message": msg }
                                });
                                let mut w = c_write.lock().await;
                                let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                                let _ = w.flush().await;
                                continue;
                            }
                        }
                    }
                    if s_write
                        .write_all(format!("{line}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        break;
                    }
                    let _ = s_write.flush().await;
                }
            });
            tokio::spawn(async move {
                let mut lines = BufReader::new(s_read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line)
                        && let Some(id) = val.get("id")
                        && pending_s2c.lock().unwrap().remove(id)
                        && let Some(mode) = val
                            .pointer("/result/confirmed/settings/appearance/mode")
                            .and_then(serde_json::Value::as_str)
                    {
                        apply_receipts.lock().unwrap().push(mode.to_owned());
                    }
                    let mut w = c_write_s2c.lock().await;
                    if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = w.flush().await;
                }
            });
            let (cr, cw) = tokio::io::split(client_end);
            crate::rpc::PeerRpcClient::from_client(
                LocalCoreClient::connect_io(
                    cr,
                    cw,
                    LocalCoreClientConfig::new(&home_path).with_heartbeat_interval(None),
                )
                .await
                .unwrap(),
            )
        }
    });

    let bridge = crate::state::RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        crate::state::apply_wave1_verification_fixture(s);
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    let _ticket = crate::state_wave4::edits::Read::issue(&rpc, &bridge, false, false);
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Unknown
    );

    let mut worker_rx = bridge.test_worker();
    let (pref_tx, mut pref_rx) = tokio::sync::mpsc::unbounded_channel::<AppCommand>();
    let pref_completed = Arc::new(AtomicUsize::new(0));
    let worker_handles = {
        let rpc_p = rpc.clone();
        let bridge_p = Arc::clone(&bridge);
        let done_p = Arc::clone(&pref_completed);
        let h_pref = rt.spawn(async move {
            while let Some(cmd) = pref_rx.recv().await {
                Box::pin(handle_wave4_worker_command(&rpc_p, &bridge_p, cmd)).await;
                done_p.fetch_add(1, Ordering::SeqCst);
            }
        });
        let rpc_r = rpc.clone();
        let bridge_r = Arc::clone(&bridge);
        let h_route = rt.spawn(async move {
            while let Some(cmd) = worker_rx.recv().await {
                match cmd {
                    cmd @ (AppCommand::SavePreferencesAt { .. }
                    | AppCommand::SetLocale { .. }
                    | AppCommand::SetEmergencyStopHotkey(_)
                    | AppCommand::SetSyncRuntimeQuotas(_)) => {
                        let _ = pref_tx.send(cmd);
                    }
                    AppCommand::SetTheme(mode) => {
                        let pref_mode = if mode == FrostTheme::Paper {
                            crate::rpc::SettingsAppearanceMode::Light
                        } else {
                            crate::rpc::SettingsAppearanceMode::Dark
                        };
                        let mut queued = None;
                        bridge_r.update_snapshot(|s| {
                            let edit = theme_intent(s, pref_mode);
                            queued = Some((s.appearance_seq, edit));
                        });
                        if let Some((seq, edit)) = queued {
                            let _ = pref_tx.send(AppCommand::SavePreferencesAt { seq, edit });
                        }
                    }
                    AppCommand::RefreshSettings => {
                        let rpc_c = rpc_r.clone();
                        let bridge_c = Arc::clone(&bridge_r);
                        tokio::spawn(async move {
                            handle_wave4_worker_command(
                                &rpc_c,
                                &bridge_c,
                                AppCommand::RefreshSettings,
                            )
                            .await;
                        });
                    }
                    _ => {}
                }
            }
        });
        (h_pref, h_route)
    };

    static R5_SHELL_CTX: Mutex<Option<Arc<crate::state::RuntimeBridge>>> = Mutex::new(None);
    *R5_SHELL_CTX.lock().unwrap() = Some(Arc::clone(&bridge));

    #[component]
    fn R5ShellToggleHarness() -> impl IntoElement {
        let bridge = R5_SHELL_CTX.lock().unwrap().take().unwrap();
        let snap = bridge.snapshot();
        crate::ui::shell::peer_shell_with_bridge(
            crate::ui::shell::ShellProps {
                initial_snapshot: Some(snap),
                initial_view_mode: crate::state::ShellViewMode::SettingsCenter,
                initial_settings_section: SettingsSection::General,
                subscribe_bridge: true,
                ..crate::ui::shell::ShellProps::default()
            },
            bridge,
        )
    }

    let root = nsh_testing::windowed_root::<R5ShellToggleHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(960.0));
    cfg.environment.window = nsh_core::geometry::size(px(1280.0), px(960.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(960.0)))
        .unwrap();
    app.wait_for("分支名前缀").unwrap();

    let wait_for_completed = |app: &mut nsh_testing::Headless, target: usize| {
        let start = Instant::now();
        while pref_completed.load(Ordering::SeqCst) < target
            && start.elapsed() < Duration::from_secs(4)
        {
            std::thread::sleep(Duration::from_millis(10));
            app.wait(Duration::from_millis(2)).unwrap();
        }
        app.wait(Duration::from_millis(4)).unwrap();
        app.wait(Duration::from_millis(4)).unwrap();
        assert!(
            pref_completed.load(Ordering::SeqCst) >= target,
            "timed out waiting for preference_tx completion {target}"
        );
    };

    // 1. Negative no-request control under Unknown (before readForEdit):
    //    real ToggleTheme goes through peer_shell -> preference_tx -> edits::write -> 0 wire requests!
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_for_completed(&mut app, 1);
    assert!(apply_requests.lock().unwrap().is_empty());
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );

    // 2. Negative no-request controls under ReadFailed (-32000), LegacyUnsupported (-32601),
    //    and Unauthorized (-32005): real ToggleTheme MUST send 0 wire requests in every state.
    for (idx, (code, msg, expected_kind)) in [
        (-32000, "R5_SHELL_READ_FAIL", FailureKind::Unknown),
        (-32601, "Method not found", FailureKind::Unsupported),
        (
            i64::from(peer_contract::errors::CODE_UNAUTHORIZED),
            "R5_SHELL_UNAUTH",
            FailureKind::Unauthorized,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        *read_fault.lock().unwrap() = Some((code, msg));
        rt.block_on(refresh(&rpc, &bridge));
        app.wait(Duration::from_millis(4)).unwrap();
        bridge.send_ui_command(AppCommand::ToggleTheme);
        wait_for_completed(&mut app, 2 + idx);
        assert!(
            apply_requests.lock().unwrap().is_empty(),
            "ToggleTheme under {expected_kind:?} must send 0 wire requests"
        );
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(expected_kind)
        );
    }

    // 3. Positive control: recover Conditional (0 auto-writes!), send two consecutive real
    //    ToggleTheme commands through peer_shell + preference_tx and verify exact wire request
    //    and confirmed receipt order (`dark` then `light`).
    *read_fault.lock().unwrap() = None;
    rt.block_on(refresh(&rpc, &bridge));
    app.wait(Duration::from_millis(4)).unwrap();
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert!(apply_requests.lock().unwrap().is_empty());

    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_for_completed(&mut app, 5);
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_for_completed(&mut app, 6);
    assert_eq!(
        *apply_requests.lock().unwrap(),
        vec![
            ("appearance.mode".to_owned(), "dark".to_owned()),
            ("appearance.mode".to_owned(), "light".to_owned()),
        ]
    );
    assert_eq!(
        *apply_receipts.lock().unwrap(),
        vec!["dark".to_owned(), "light".to_owned()]
    );

    // 4. External advancement after local save -> refresh publishes new revision -> real
    //    ToggleTheme sends fresh expected (zero regression to stale last_writer) and commits!
    rt.block_on(async {
        let (a, b) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(a);
        tokio::spawn(serve_connection(Arc::clone(&engine), sr, sw));
        let (cr, cw) = tokio::io::split(b);
        let ext_rpc = crate::rpc::PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        );
        let rev = read(&ext_rpc).await.unwrap().revisions;
        let _ = ext_rpc
            .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
                operation: "r5-shell-ext-system".into(),
                changes: vec![PreferenceChange {
                    field: "appearance.mode".into(),
                    expected: rev["appearance.mode"].clone(),
                    change: PreferenceAction::Set(
                        serde_json::from_value(serde_json::json!("system")).unwrap(),
                    ),
                }],
            })
            .await
            .unwrap();
    });
    rt.block_on(refresh(&rpc, &bridge));
    app.wait(Duration::from_millis(4)).unwrap();
    assert!(
        !bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_for_completed(&mut app, 7);
    assert_eq!(apply_requests.lock().unwrap().len(), 3);
    assert_eq!(apply_receipts.lock().unwrap().len(), 3);
    let raw_after_ext: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("settings.json")).unwrap())
            .unwrap();
    assert!(
        matches!(
            raw_after_ext["appearance"]["mode"].as_str(),
            Some("dark" | "light")
        ),
        "ToggleTheme after external system advancement must commit without regression: {raw_after_ext}"
    );

    // 5. ReadFailed while typing + recovery: 450ms debounce blocked with 0 extra wire writes,
    //    draft preserved, recovery clears queued_writer with 0 auto-writes, then explicit edit commits!
    app.type_text("分支名前缀", "r5").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    *read_fault.lock().unwrap() = Some((-32000, "R5_DEBOUNCE_READ_FAIL"));
    rt.block_on(refresh(&rpc, &bridge));
    app.wait(Duration::from_millis(20)).unwrap();
    for _ in 0..15 {
        app.wait(Duration::from_millis(40)).unwrap();
    }
    wait_for_completed(&mut app, 8);
    assert_eq!(
        apply_requests.lock().unwrap().len(),
        3,
        "450ms debounce during ReadFailed must send 0 extra applyChanges"
    );
    assert_eq!(
        app.screen().input_text("分支名前缀").unwrap(),
        Some("base/r5")
    );

    *read_fault.lock().unwrap() = None;
    rt.block_on(refresh(&rpc, &bridge));
    app.wait(Duration::from_millis(20)).unwrap();
    assert_eq!(apply_requests.lock().unwrap().len(), 3);
    assert!(bridge.snapshot().edits.queued_writer.is_empty());

    app.type_text("分支名前缀", "ok").unwrap();
    for _ in 0..15 {
        app.wait(Duration::from_millis(40)).unwrap();
    }
    wait_for_completed(&mut app, 9);
    assert_eq!(apply_requests.lock().unwrap().len(), 4);
    assert_eq!(
        apply_requests.lock().unwrap()[3],
        ("git.branchPrefix".to_owned(), "base/r5ok".to_owned())
    );
    let raw_final: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(raw_final["git"]["branchPrefix"], "base/r5ok");

    worker_handles.0.abort();
    worker_handles.1.abort();
}

#[test]
fn r6_ce04_settings_retry_single_use_double_click_stale_refresh_and_replaced_failure_identity() {
    use crate::state::AppCommand;
    use crate::state_wave4::edits::{
        FailureKind, Intent, PreferenceCapability, PreferenceFailure, Source,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, SystemTime};

    type RetryHarnessCtx = (
        Arc<crate::state::RuntimeBridge>,
        Arc<Mutex<Vec<Intent>>>,
        Arc<Mutex<Vec<crate::rpc::SettingsAppearanceMode>>>,
        Arc<AtomicUsize>,
    );
    static NEXT_R6_RETRY: Mutex<Option<RetryHarnessCtx>> = Mutex::new(None);

    #[component]
    fn R6RetryHarness() -> impl IntoElement {
        let (bridge, saves, theme_flips, refreshes) = NEXT_R6_RETRY.lock().unwrap().take().unwrap();
        let initial = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        let glass = signal(72u8);
        let fields = crate::ui::runtime_fields::RuntimeFields::new(&initial);
        let snapshot = signal(initial);
        provide_context(fields);
        provide_context(crate::ui::controls::NoticeBus::new());
        provide_context(Arc::clone(&bridge));
        let refresh_count = Arc::clone(&refreshes);
        provide_context(crate::ui::shell_wave4::SettingsDispatch(Rc::new(
            move |cmd| {
                if matches!(cmd, AppCommand::RefreshSettings) {
                    refresh_count.fetch_add(1, Ordering::SeqCst);
                }
            },
        )));
        let active = signal(SettingsSection::Appearance);
        let locate_git = signal(false);
        let recording = signal(false);
        let airspace = OverlayAirspaceCoordinator::new();
        let mut cbs = noop_callbacks();
        let saves_cb = Arc::clone(&saves);
        let bridge_send = Arc::clone(&bridge);
        cbs.on_save_settings = Rc::new(move |mut edit| {
            bridge_send
                .update_snapshot(|s| crate::state_wave4::edits::register_intent(s, &mut edit));
            saves_cb.lock().unwrap().push(edit.clone());
            bridge_send.send_worker_command(AppCommand::SavePreferencesAt { seq: 1, edit });
        });
        let theme_cb = Arc::clone(&theme_flips);
        cbs.on_set_theme = Rc::new(move |mode| {
            theme_cb.lock().unwrap().push(mode);
        });
        let bridge_sync = Arc::clone(&bridge);
        view()
            .w_full()
            .h_full()
            .child(settings_center_view(
                theme,
                glass,
                snapshot,
                active,
                locate_git,
                recording,
                airspace,
                Some(false),
                cbs,
            ))
            .child(
                crate::ui::controls::PeerButton::ghost(theme, "sync-r6")
                    .on_press(move || {
                        let next = bridge_sync.snapshot();
                        fields.error.set(next.command_error.clone());
                        fields.live.set(next.clone());
                        snapshot.set(next);
                    })
                    .build()
                    .test_id("r6-sync-snap-btn"),
            )
    }

    let start_harness = |bridge: Arc<crate::state::RuntimeBridge>| {
        let saves = Arc::new(Mutex::new(Vec::<Intent>::new()));
        let theme_flips = Arc::new(Mutex::new(Vec::<crate::rpc::SettingsAppearanceMode>::new()));
        let refreshes = Arc::new(AtomicUsize::new(0));
        *NEXT_R6_RETRY.lock().unwrap() = Some((
            Arc::clone(&bridge),
            Arc::clone(&saves),
            Arc::clone(&theme_flips),
            Arc::clone(&refreshes),
        ));
        let root = nsh_testing::windowed_root::<R6RetryHarness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.reduce_motion = true;
        cfg.viewport = nsh_core::geometry::size(px(1280.0), px(900.0));
        cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.set_viewport(nsh_core::geometry::size(px(1280.0), px(900.0)))
            .unwrap();
        app.wait_for("id:settings-error-banner").unwrap();
        (app, saves, theme_flips, refreshes)
    };

    let make_retry_bridge = |rev: &str, mode_val: &str| {
        let source = Source {
            client: 1,
            connection: 1,
            generation: 1,
            attachment: 0,
        };
        let revs = std::collections::BTreeMap::from([
            ("appearance.mode".to_owned(), rev.to_owned()),
            ("git.branchPrefix".to_owned(), "rev-git-1".to_owned()),
        ]);
        let mut orig = Intent::new(source);
        orig.push(&revs, "appearance.mode", serde_json::json!(mode_val));
        let bridge = crate::state::RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.locale = "zh-CN".into();
            s.connected = true;
            s.command_error = Some("本地服务正忙，修改尚未提交，可点击重试。".into());
            s.edits.source = source;
            s.edits.revisions = revs.clone();
            s.edits.preference_capability = PreferenceCapability::Conditional;
            s.edits
                .failed
                .insert("appearance.mode".into(), orig.operation);
            s.edits.preference_failure = Some(PreferenceFailure {
                op: orig.operation,
                kind: FailureKind::TransientNotWritten,
                source,
                fields: orig.keys(),
                message: "本地服务正忙，修改尚未提交，可点击重试。".into(),
                retry: Some(Box::new(orig.clone())),
            });
        });
        (bridge, source, revs, orig.operation)
    };

    // 1. Double-click on rendered "重试" button (BEFORE UI re-renders!) + queue failure
    //    (`worker_tx == None`):
    //    - Render must NOT consume `preference_failure.retry` or dispatch writes.
    //    - Two back-to-back clicks emit EXACTLY 1 intent (fresh op > orig_op) and 1 theme flip.
    //    - Failed draft tracking stays intact and `settings_saved` stays None (no false success).
    {
        let (bridge, _, _, orig_op) = make_retry_bridge("rev-1", "dark");
        let (mut app, saves, theme_flips, refreshes) = start_harness(Arc::clone(&bridge));
        assert!(
            saves.lock().unwrap().is_empty(),
            "rendering error banner must NOT dispatch a write"
        );
        assert!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .and_then(|f| f.retry.as_ref())
                .is_some(),
            "rendering error banner must NOT consume preference_failure.retry"
        );

        app.press("重试").unwrap();
        app.press("重试").unwrap();
        app.wait(Duration::from_millis(16)).unwrap();

        {
            let dispatched = saves.lock().unwrap();
            assert_eq!(
                dispatched.len(),
                1,
                "double-clicking Retry must atomically consume once and dispatch at most 1 write"
            );
            assert!(
                dispatched[0].operation > orig_op,
                "consumed retry must allocate a fresh operation ID greater than original failure op"
            );
        }
        assert_eq!(
            theme_flips.lock().unwrap().len(),
            1,
            "second click must not trigger duplicate immediate theme feedback"
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        let after = bridge.snapshot();
        assert!(
            after
                .edits
                .preference_failure
                .as_ref()
                .and_then(|f| f.retry.as_ref())
                .is_none(),
            "retry token must be atomically cleared on first click"
        );
        assert!(
            after.settings_saved.is_none(),
            "failed/closed queue must never fabricate settings_saved"
        );
        assert!(
            after.edits.failed.contains_key("appearance.mode"),
            "failed field tracking must remain intact so draft is never eaten"
        );
    }

    // 2. Click-time refresh / revision advance between render and click:
    //    Button already rendered as "重试", then background refresh advances revision
    //    before click -> clicking the stale rendered button sends 0 writes, 0 theme flips,
    //    0 false success, and keeps draft intact.
    {
        let (bridge, _, _, _) = make_retry_bridge("rev-a", "dark");
        let (mut app, saves, theme_flips, refreshes) = start_harness(Arc::clone(&bridge));
        bridge.update_snapshot(|s| {
            s.edits
                .revisions
                .insert("appearance.mode".into(), "rev-b".into());
        });
        app.press("重试").unwrap();
        app.wait(Duration::from_millis(16)).unwrap();
        assert!(
            saves.lock().unwrap().is_empty(),
            "stale rendered Retry button must send 0 writes after click-time revision refresh"
        );
        assert!(
            theme_flips.lock().unwrap().is_empty(),
            "stale rendered Retry button must not flip visual theme"
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        assert!(bridge.snapshot().settings_saved.is_none());
    }

    // 3. Replaced failure identity between render and click:
    //    Banner rendered for Failure A (op_a, appearance.mode -> dark). Before click,
    //    snapshot's `preference_failure` is replaced by a DIFFERENT retryable Failure B
    //    (op_b != op_a, git.branchPrefix -> "new/"). Clicking the OLD rendered button MUST
    //    NOT consume Failure B's retry! Only after re-rendering for Failure B may clicking
    //    the new button consume Failure B once.
    {
        let (bridge, source, revs, op_a) = make_retry_bridge("rev-a", "dark");
        let (mut app, saves, theme_flips, refreshes) = start_harness(Arc::clone(&bridge));

        let mut orig_b = Intent::new(source);
        orig_b.push(&revs, "git.branchPrefix", serde_json::json!("new/"));
        assert_ne!(orig_b.operation, op_a);
        let op_b = orig_b.operation;
        bridge.update_snapshot(|s| {
            s.edits.preference_failure = Some(PreferenceFailure {
                op: op_b,
                kind: FailureKind::TransientNotWritten,
                source,
                fields: orig_b.keys(),
                message: "另一项设置暂未提交，可点击重试。".into(),
                retry: Some(Box::new(orig_b.clone())),
            });
        });

        // Click OLD rendered button (bound only to Failure A's identity `(source, op_a)`).
        app.press("重试").unwrap();
        app.wait(Duration::from_millis(16)).unwrap();
        assert!(
            saves.lock().unwrap().is_empty(),
            "old button rendered for Failure A must NEVER consume replacement Failure B"
        );
        assert!(theme_flips.lock().unwrap().is_empty());
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        assert!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .and_then(|f| f.retry.as_ref())
                .is_some(),
            "replacement Failure B's retry token must remain untouched after stale button click"
        );

        // Now sync UI so banner re-renders for Failure B, and click the NEW button once.
        app.press("id:r6-sync-snap-btn").unwrap();
        app.wait(Duration::from_millis(16)).unwrap();
        app.press("重试").unwrap();
        app.press("重试").unwrap();
        app.wait(Duration::from_millis(16)).unwrap();
        let dispatched = saves.lock().unwrap();
        assert_eq!(
            dispatched.len(),
            1,
            "new button bound to Failure B must consume Failure B exactly once"
        );
        assert_eq!(dispatched[0].changes[0].field, "git.branchPrefix");
        assert!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .and_then(|f| f.retry.as_ref())
                .is_none()
        );
    }
}

#[test]
fn r6_ce02_real_shell_settings_toggle_settings_debounce_and_remount_continuity() {
    use crate::state::AppCommand;
    use crate::state_wave4::{
        edits::{PreferenceCapability, read, refresh, theme_intent},
        handle_wave4_worker_command,
    };
    use peer_contract::params::{ApplyPreferencesParams, PreferenceAction, PreferenceChange};
    use peer_core_rpc::{
        CoreEngine, CoreServerConfig, LocalCoreClient, LocalCoreClientConfig, serve_connection,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant, SystemTime};

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().to_path_buf()),
        Default::default(),
        None,
    )
    .unwrap();

    let rpc = rt.block_on(async {
        let (a, b) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(a);
        tokio::spawn(serve_connection(Arc::clone(&engine), sr, sw));
        let (cr, cw) = tokio::io::split(b);
        let client = crate::rpc::PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        );
        client
            .update_settings_patch(serde_json::json!({ "locale": "zh-CN" }))
            .await
            .unwrap();
        let rev = read(&client).await.unwrap().revisions;
        let _ = client
            .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
                operation: "r6-shell-seed-system".into(),
                changes: vec![
                    PreferenceChange {
                        field: "appearance.mode".into(),
                        expected: rev["appearance.mode"].clone(),
                        change: PreferenceAction::Set(
                            serde_json::from_value(serde_json::json!("system")).unwrap(),
                        ),
                    },
                    PreferenceChange {
                        field: "git.branchPrefix".into(),
                        expected: rev["git.branchPrefix"].clone(),
                        change: PreferenceAction::Set(
                            serde_json::from_value(serde_json::json!("base/")).unwrap(),
                        ),
                    },
                ],
            })
            .await
            .unwrap();
        client
    });

    let bridge = crate::state::RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        crate::state::apply_wave1_verification_fixture(s);
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    rt.block_on(refresh(&rpc, &bridge));
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );

    // Hold the serial `preference_tx` consumer with a gate so Settings -> ToggleTheme -> Settings
    // truly queue back-to-back before the first commit settles (real CE-02 cross-entry race!).
    let consumer_gate = Arc::new(tokio::sync::Notify::new());
    let consumer_open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pref_enqueued = Arc::new(AtomicUsize::new(0));
    let pref_completed = Arc::new(AtomicUsize::new(0));
    let mut worker_rx = bridge.test_worker();
    let (pref_tx, mut pref_rx) = tokio::sync::mpsc::unbounded_channel::<AppCommand>();
    let worker_handles = {
        let rpc_p = rpc.clone();
        let bridge_p = Arc::clone(&bridge);
        let done_p = Arc::clone(&pref_completed);
        let gate_p = Arc::clone(&consumer_gate);
        let open_p = Arc::clone(&consumer_open);
        let h_pref = rt.spawn(async move {
            while let Some(cmd) = pref_rx.recv().await {
                while !open_p.load(Ordering::SeqCst) {
                    gate_p.notified().await;
                }
                Box::pin(handle_wave4_worker_command(&rpc_p, &bridge_p, cmd)).await;
                done_p.fetch_add(1, Ordering::SeqCst);
            }
        });
        let bridge_r = Arc::clone(&bridge);
        let enq_r = Arc::clone(&pref_enqueued);
        let h_route = rt.spawn(async move {
            while let Some(cmd) = worker_rx.recv().await {
                match cmd {
                    cmd @ (AppCommand::SavePreferencesAt { .. }
                    | AppCommand::SetLocale { .. }
                    | AppCommand::SetEmergencyStopHotkey(_)
                    | AppCommand::SetSyncRuntimeQuotas(_)) => {
                        let _ = pref_tx.send(cmd);
                        enq_r.fetch_add(1, Ordering::SeqCst);
                    }
                    AppCommand::SetTheme(mode) => {
                        let pref_mode = if mode == FrostTheme::Paper {
                            crate::rpc::SettingsAppearanceMode::Light
                        } else {
                            crate::rpc::SettingsAppearanceMode::Dark
                        };
                        let mut queued = None;
                        bridge_r.update_snapshot(|s| {
                            let edit = theme_intent(s, pref_mode);
                            queued = Some((s.appearance_seq, edit));
                        });
                        if let Some((seq, edit)) = queued {
                            let _ = pref_tx.send(AppCommand::SavePreferencesAt { seq, edit });
                            enq_r.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    _ => {}
                }
            }
        });
        (h_pref, h_route)
    };

    static R6_SHELL_CTX: Mutex<Option<Arc<crate::state::RuntimeBridge>>> = Mutex::new(None);
    *R6_SHELL_CTX.lock().unwrap() = Some(Arc::clone(&bridge));

    #[component]
    fn R6ShellInterleaveHarness() -> impl IntoElement {
        let bridge = R6_SHELL_CTX.lock().unwrap().take().unwrap();
        let snap = bridge.snapshot();
        crate::ui::shell::peer_shell_with_bridge(
            crate::ui::shell::ShellProps {
                initial_snapshot: Some(snap),
                initial_view_mode: crate::state::ShellViewMode::SettingsCenter,
                initial_settings_section: SettingsSection::Appearance,
                subscribe_bridge: true,
                ..crate::ui::shell::ShellProps::default()
            },
            bridge,
        )
    }

    let root = nsh_testing::windowed_root::<R6ShellInterleaveHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::geometry::size(px(1280.0), px(960.0));
    cfg.environment.window = nsh_core::geometry::size(px(1280.0), px(960.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1280.0), px(960.0)))
        .unwrap();
    app.wait_for("深色 Obsidian").unwrap();

    let wait_enqueued = |app: &mut nsh_testing::Headless, target: usize| {
        let start = Instant::now();
        while pref_enqueued.load(Ordering::SeqCst) < target
            && start.elapsed() < Duration::from_secs(4)
        {
            std::thread::sleep(Duration::from_millis(10));
            app.wait(Duration::from_millis(2)).unwrap();
        }
        assert!(
            pref_enqueued.load(Ordering::SeqCst) >= target,
            "timed out waiting for preference_tx enqueue {target}"
        );
    };
    let wait_completed = |app: &mut nsh_testing::Headless, target: usize| {
        let start = Instant::now();
        while pref_completed.load(Ordering::SeqCst) < target
            && start.elapsed() < Duration::from_secs(4)
        {
            std::thread::sleep(Duration::from_millis(10));
            app.wait(Duration::from_millis(2)).unwrap();
        }
        app.wait(Duration::from_millis(8)).unwrap();
        assert!(
            pref_completed.load(Ordering::SeqCst) >= target,
            "timed out waiting for preference_tx completion {target}"
        );
    };

    // 1. Real UI non-same-value cross-entry interleaving while consumer is gated:
    //    Settings("深色 Obsidian") -> ToggleTheme(Light) -> Settings("跟随系统").
    app.press("深色 Obsidian").unwrap();
    wait_enqueued(&mut app, 1);
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_enqueued(&mut app, 2);
    app.press("跟随系统").unwrap();
    wait_enqueued(&mut app, 3);

    consumer_open.store(true, Ordering::SeqCst);
    consumer_gate.notify_waiters();
    wait_completed(&mut app, 3);

    assert!(
        bridge.snapshot().edits.preference_failure.is_none(),
        "real UI Settings -> ToggleTheme -> Settings must commit cleanly without false conflict: {:?}",
        bridge.snapshot().edits.preference_failure
    );
    let raw_after_chain: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(raw_after_chain["appearance"]["mode"], "system");

    // 2. Debounced text draft + ToggleTheme toggle-and-revert (<450ms):
    //    Switch to General, type `r6`, toggle theme twice during <450ms -> draft stays
    //    intact and flushes cleanly after 450ms.
    app.press("通用").unwrap();
    app.wait_for("分支名前缀").unwrap();
    app.type_text("分支名前缀", "r6").unwrap();
    app.wait(Duration::from_millis(40)).unwrap();
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_completed(&mut app, 4);
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_completed(&mut app, 5);
    assert_eq!(
        app.screen().input_text("分支名前缀").unwrap(),
        Some("base/r6"),
        "ToggleTheme toggle-and-revert must never overwrite unsaved delayed text draft"
    );
    for _ in 0..15 {
        app.wait(Duration::from_millis(40)).unwrap();
    }
    wait_completed(&mut app, 6);
    let raw_after_debounce: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(raw_after_debounce["git"]["branchPrefix"], "base/r6");

    // 3. Locale remount (`SettingsContinuity`) without parallel `previous_writes`:
    //    Switch locale to trigger Settings remount, then interleave Settings + ToggleTheme.
    bridge.update_snapshot(|s| {
        s.locale = "en-US".into();
        s.settings_state.locale = "en-US".into();
    });
    app.wait(Duration::from_millis(20)).unwrap();
    app.wait_for("Appearance").unwrap();
    app.press("Appearance").unwrap();
    app.wait_for("Obsidian").unwrap();
    let first_en_btn = if bridge.snapshot().settings_state.appearance_mode
        == crate::rpc::SettingsAppearanceMode::Dark
    {
        "Paper"
    } else {
        "Obsidian"
    };
    consumer_open.store(false, Ordering::SeqCst);
    app.press(first_en_btn).unwrap();
    wait_enqueued(&mut app, 7);
    bridge.send_ui_command(AppCommand::ToggleTheme);
    wait_enqueued(&mut app, 8);
    app.press("System").unwrap();
    wait_enqueued(&mut app, 9);
    consumer_open.store(true, Ordering::SeqCst);
    consumer_gate.notify_waiters();
    wait_completed(&mut app, 9);
    assert!(bridge.snapshot().edits.preference_failure.is_none());
    let raw_after_remount: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(raw_after_remount["appearance"]["mode"], "system");

    worker_handles.0.abort();
    worker_handles.1.abort();
}
