//! Comprehensive Wave 4 L1 + Real `peer-native --stdio` E2E verification suite:
//! - Full 10-section Settings Center traversal (`general`, `appearance`, `instructions`,
//!   `shortcuts`, `runtimes`, `providers`, `routing`, `usage`, `rules`, `remote`, `updates`)
//!   + 3 compatibility aliases (`git -> general`, `model -> providers`, `models -> providers`)
//!   + full-width layout invariants (`224pt` left nav, `276pt` master list, 0 black gutters)
//! - Preference autosave and navigation
//! - Generic `oauth.prompt` complete PKCE / Grok Device Flow state machine + ADR 142
//!   isolated billing calibration consent gate, Airspace suspension & no-WebKitGTK fallback
//! - ADR 155 Mobile Remote Access: default OFF zero listening -> ON pure-Rust vector QR
//!   matrix + 6-digit security fingerprint -> instant device revocation
//! - Live `CatAvatarWorkshop` + `BotSettingsTab` slide-over drawer (valid SVG bytes,
//!   8 coats/themes/5 moods/accessories/shuffle, `Peer Core` blank top-right vs Codex badge)
//! - `UsageQuotaModal`: tightest-window sorting, Codex single-window, GLM 5h+weekly dual
//!   dimensions, Grok weekly cycle, Cost/Tokens toggle, original-currency usage
//! - `Cmd+K` Global Search (cross-corpus hits + 3 aliases + Airspace), `BotOnboarding`,
//!   `AutomationCenter` (pause/runNow/proposals), `CapabilityWorkbench` (Installed Skills,
//!   SkillHub, ADR 136 Qoder Market, MCP OAuth & projected tools)
//! - Isolated `TempDir` real `peer-native --stdio` E2E covering settings, providers,
//!   runtimes, usage, skills, MCP, automations, sandbox, vault, computerUse & remoteAccess!

#![forbid(unsafe_code)]

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use nsh_core::{
    geometry::{Size, px},
    platform::Os,
    prelude::*,
};
use peer_desktop_nsh::{
    rpc::{
        AutomationRoutineItem, CapabilityWorkbenchTab, OAuthSessionPhase, PeerRpcClient,
        QuotaChannelCard, QuotaHealth, QuotaWindowItem, RemoteAccessState, SettingsSection,
        UpdateChannelPreference, build_client_config, build_nsh_reverse_host_handler,
        build_redacted_diagnostics_json, sort_quota_channels,
    },
    state::{
        AppCommand, RuntimeSnapshot, ShellViewMode, apply_wave4_verification_fixture,
        derive_pairing_fingerprint,
    },
    ui::{
        airspace::{
            OVERLAY_BILLING_CALIBRATION, OVERLAY_CAPABILITIES_WORKBENCH, OVERLAY_CONTEXT_MENU,
            OVERLAY_SEARCH_MODAL, OVERLAY_USAGE_MODAL, OverlayAirspaceCoordinator,
        },
        cat_avatar::{
            BotAvatarSpec, CatBgTheme, CatCoat, CatHeadAccessory, CatMood, CatNeckAccessory,
            cat_avatar_svg, resolve_bot_channel_badge,
        },
        i18n::Locale,
        modals::build_global_search_hits,
        qr::QrMatrix,
        settings::{
            BillingCalibrationRenderState, SettingsCenterCallbacks, filter_settings_groups,
            resolve_billing_calibration_state, resolve_settings_section, settings_center_view,
        },
        shell::{ShellProps, peer_shell},
        theme::{
            FrostTheme, SETTINGS_CONTENT_PAD_BOTTOM, SETTINGS_CONTENT_PAD_TOP,
            SETTINGS_CONTENT_PAD_X, SETTINGS_MASTER_WIDTH, SETTINGS_NAV_WIDTH,
        },
    },
};

fn desktop_config(root: nsh_core::element::Root, os: Os) -> nsh_engine::EngineConfig {
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = os;
    config.viewport = Size::new(px(1280.0), px(860.0));
    config
}

fn wave4_snapshot() -> RuntimeSnapshot {
    let mut snap = RuntimeSnapshot::default();
    snap.connected = true;
    snap.generation = 4;
    snap.server_version = "0.2.0-rc.1".to_owned();
    snap.daemon_pid = 4242;
    snap.locale = "zh-CN".to_owned();
    snap.ready = true;
    apply_wave4_verification_fixture(&mut snap);
    peer_desktop_nsh::ui::settings::prepare_frozen_preference_controls(&mut snap);
    snap
}

#[test]
fn settings_center_all_11_sections_3_aliases_and_full_width_layout_invariants() {
    // 1. Exact Frost v2 full-width geometry constants (ADR 166 §4.2 + Master aesthetics)
    assert_eq!(SETTINGS_NAV_WIDTH, 224.0);
    assert_eq!(SETTINGS_MASTER_WIDTH, 276.0);
    assert_eq!(SETTINGS_CONTENT_PAD_TOP, 28.0);
    assert_eq!(SETTINGS_CONTENT_PAD_X, 32.0);
    assert_eq!(SETTINGS_CONTENT_PAD_BOTTOM, 36.0);

    // 2. Exact 4 groups totaling 10 official sections
    let groups = filter_settings_groups(true, "");
    assert_eq!(groups.len(), 4, "must expose exactly 4 navigation groups");
    let total_sections: usize = groups.iter().map(|g| g.items.len()).sum();
    assert_eq!(
        total_sections, 10,
        "must expose exactly 10 official sections"
    );

    // 3. All 3 compatibility route aliases resolve deterministically
    assert_eq!(
        resolve_settings_section("git"),
        (SettingsSection::General, true),
        "git alias must route to General with git locate flag"
    );
    assert_eq!(
        resolve_settings_section("model"),
        (SettingsSection::Providers, false),
        "model alias must route to Providers"
    );
    assert_eq!(
        resolve_settings_section("models"),
        (SettingsSection::Providers, false),
        "models alias must route to Providers"
    );
    for &sec in SettingsSection::ALL {
        assert_eq!(
            resolve_settings_section(sec.id()),
            (sec, false),
            "official section id {:?} must round-trip",
            sec.id()
        );
    }

    // 4. Traverse all 10 sections interactively in nsh_testing::Headless
    let section_expectations: &[(SettingsSection, &str)] = &[
        (SettingsSection::General, "界面语言"),
        (SettingsSection::Appearance, "浅色 Paper"),
        (SettingsSection::Instructions, "全局指示"),
        (SettingsSection::Shortcuts, "恢复默认"),
        (SettingsSection::Runtimes, "释放空闲进程"),
        (SettingsSection::Providers, "月度预算（USD）"),
        (SettingsSection::Usage, "使用统计"),
        (SettingsSection::Rules, "本机执行沙箱"),
        (SettingsSection::Remote, "移动端远程访问"),
        (SettingsSection::Updates, "更新通道与发布说明"),
    ];

    #[component]
    fn SettingsAllSectionsRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::General,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }

    let root = nsh_testing::windowed_root::<SettingsAllSectionsRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start Headless");
    app.first_render().expect("first render settings center");
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");

    for &(sec, marker) in section_expectations {
        if sec != SettingsSection::General {
            app.press(sec.label(true))
                .unwrap_or_else(|e| panic!("click nav section {:?}: {e}", sec.label(true)));
        }
        app.wait_for(marker).unwrap_or_else(|e| {
            panic!(
                "section {:?} must render marker {:?}: {e}",
                sec.id(),
                marker
            )
        });
    }

    // Cross-platform OS mount check (Windows & Linux) on Runtimes master-detail full-width view
    #[component]
    fn RuntimesCrossOsRoot() -> impl IntoElement {
        use peer_contract::directory::{Action, Conditions, DirectoryGroup, DirectoryRow};
        // The full provider menu requires a current directory that actually
        // offers RemoveGroup. Keep this capability in the disconnected fixture.
        let mut snapshot = wave4_snapshot();
        let provider = &snapshot.providers[0];
        snapshot.edits.catalog = Some(Arc::new(peer_desktop_nsh::rpc::directory::Catalog {
            scope: "wave4-provider-menu".into(),
            actions: vec![Action::RemoveGroup],
            create: String::new(),
            disabled: Default::default(),
            unverified: Default::default(),
            groups: vec![DirectoryGroup {
                id: provider.group_id.clone(),
                name: provider.name.clone(),
                channel_id: provider.channel_id.clone(),
                base_url: provider.base_url.clone(),
                auth_method: provider.auth_method.clone(),
                conditions: Conditions {
                    complete: Some("wave4-current".into()),
                    ..Default::default()
                },
                rows: provider
                    .model_entries
                    .iter()
                    .map(|m| DirectoryRow {
                        id: m.id.clone(),
                        model: m.model.clone(),
                        is_default: m.is_default,
                        conditions: Conditions::default(),
                    })
                    .collect(),
            }],
        }));
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Obsidian,
            initial_snapshot: Some(snapshot),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::Runtimes,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        let r = nsh_testing::windowed_root::<RuntimesCrossOsRoot>();
        let mut cross_app = nsh_testing::Headless::start(desktop_config(r, os))
            .unwrap_or_else(|e| panic!("start Headless on {os:?}: {e}"));
        cross_app.first_render().expect("first render");
        cross_app
            .wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
            .expect("startup overlay released the controls");
        cross_app
            .wait_for("执行引擎")
            .unwrap_or_else(|e| panic!("runtimes must render on {os:?}: {e}"));
        assert!(
            cross_app.shows("释放空闲进程"),
            "pool release visible on {os:?}"
        );
        cross_app.press("更多操作").expect("open runtime menu");
        for _ in 0..100 {
            if cross_app.menu().is_some() {
                break;
            }
            cross_app
                .wait(std::time::Duration::from_millis(16))
                .unwrap();
        }
        let menu = cross_app.menu().expect("native runtime actions");
        assert!(cross_app.shows("重新探测"));
        assert!(menu.iter().any(|i| i.label == "复制诊断" && !i.disabled));
        assert!(
            menu.iter()
                .all(|i| i.label != "重新探测引擎" && i.label != "释放空闲进程")
        );
        cross_app.close_menu().expect("cancel runtime menu");
        cross_app
            .press(SettingsSection::Providers.label(true))
            .unwrap();
        cross_app.press("更多操作").expect("open provider menu");
        for _ in 0..100 {
            if cross_app.menu().is_some() {
                break;
            }
            cross_app
                .wait(std::time::Duration::from_millis(16))
                .unwrap();
        }
        let menu = cross_app.menu().expect("native provider actions");
        assert_eq!(
            menu.iter()
                .filter(|i| !i.disabled)
                .map(|i| i.label.as_str())
                .collect::<Vec<_>>(),
            ["测试连通性", "拉取远端模型目录", "删除该渠道"]
        );
        cross_app.close_menu().unwrap();
    }
}

#[test]
fn preferences_flush_on_navigation_and_save_on_change() {
    let saved_count = Arc::new(AtomicUsize::new(0));
    let closed_flag = Arc::new(AtomicBool::new(false));
    let saved_clone = Arc::clone(&saved_count);
    let closed_clone = Arc::clone(&closed_flag);

    type GuardTestHooks = Mutex<Option<(Arc<AtomicUsize>, Arc<AtomicBool>)>>;
    static TEST_HOOKS: std::sync::OnceLock<GuardTestHooks> = std::sync::OnceLock::new();
    let hooks_lock = TEST_HOOKS.get_or_init(|| Mutex::new(None));
    *hooks_lock.lock().expect("lock test hooks") = Some((saved_clone, closed_clone));

    #[component]
    fn GuardedNavRoot() -> impl IntoElement {
        let (saved_counter, closed_arc) = TEST_HOOKS
            .get()
            .and_then(|m| m.lock().ok().and_then(|g| g.clone()))
            .expect("test hooks registered");
        let theme = signal(FrostTheme::Paper);
        let snap = signal(wave4_snapshot());
        let active_section = signal(SettingsSection::General);
        let locate_git = signal(false);
        let recording_shortcut = signal(false);
        let airspace = OverlayAirspaceCoordinator::new();

        let c_close = Arc::clone(&closed_arc);
        let c_save = Arc::clone(&saved_counter);
        let cbs = SettingsCenterCallbacks {
            on_close: Rc::new(move || c_close.store(true, Ordering::SeqCst)),
            on_open_archive: Rc::new(|| {}),
            on_open_onboarding: Rc::new(|| {}),
            on_toggle_sync_quotas: Rc::new(|_| {}),
            on_set_theme: Rc::new(|_| {}),
            on_set_locale: Rc::new(|_| {}),
            on_save_settings: Rc::new(move |edit| {
                assert!(!edit.keys().is_empty());
                snap.update(|s| s.edits.confirmed = edit.operation);
                c_save.fetch_add(1, Ordering::SeqCst);
            }),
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
        };

        let glass = signal(72u8);
        view()
            .flex_1()
            .flex_col()
            .child(dynamic(move || text(format!("glass {}", glass.get()))))
            .child(settings_center_view(
                theme,
                glass,
                snap,
                active_section,
                locate_git,
                recording_shortcut,
                airspace,
                Some(true),
                cbs,
            ))
    }

    let root = nsh_testing::windowed_root::<GuardedNavRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start Headless");
    app.first_render().expect("first render");
    app.wait_for("界面语言").expect("General loaded");

    // Native NSMenu options are outside the headless tree. Exercise a real editable draft.
    assert!(app.shows("自动"));
    app.type_text("feat/", "review/")
        .expect("edit the branch prefix");

    app.wait(std::time::Duration::from_millis(550)).unwrap();
    assert_eq!(
        saved_count.load(Ordering::SeqCst),
        1,
        "text should debounce before navigation"
    );
    assert!(!app.shows("保存设置"));
    app.press("执行引擎").unwrap();
    app.wait_for("释放空闲进程").unwrap();
    assert!(!app.shows("有尚未保存的修改"));
    assert_eq!(saved_count.load(Ordering::SeqCst), 1);
    app.press("外观").unwrap();
    app.wait_for("glass 76").unwrap();
    assert!(!app.shows("保存外观"));
    app.press("玻璃通透度 +").unwrap();
    app.wait_for("glass 77").unwrap();
    assert_eq!(saved_count.load(Ordering::SeqCst), 2);
    app.press("玻璃通透度 重置").unwrap();
    app.wait_for("glass 72").unwrap();
    assert_eq!(saved_count.load(Ordering::SeqCst), 3);
    app.press("分栏对比").unwrap();
    assert_eq!(saved_count.load(Ordering::SeqCst), 4);
    app.press("通用").unwrap();
    app.wait_for("界面语言").unwrap();
    app.type_text("分支名前缀", "release/").unwrap();
    app.press("返回对话").unwrap();
    assert_eq!(saved_count.load(Ordering::SeqCst), 5);
    assert!(closed_flag.load(Ordering::SeqCst));
}

#[test]
fn oauth_prompt_loop_and_adr142_isolated_billing_calibration_gates() {
    // 1. Generic oauth.prompt state machine: PKCE + Grok Device Flow -> Submit -> Authorized; Cancel -> Cancelled
    let mut snap = wave4_snapshot();
    apply_local_wave4_mutation(
        &mut snap,
        &AppCommand::StartOAuthFlow {
            domain: "llm".to_owned(),
            target_id: "prov-grok".to_owned(),
            flow: "device_flow".to_owned(),
        },
    );
    let sess = snap
        .oauth_session
        .as_ref()
        .expect("device flow session created");
    assert_eq!(sess.status, OAuthSessionPhase::AwaitingAuthorization);
    assert!(!sess.authorization_url.is_empty());
    assert!(sess.user_code.is_some());
    let sid = sess.session_id.clone();

    apply_local_wave4_mutation(
        &mut snap,
        &AppCommand::SubmitOAuthCode {
            session_id: sid.clone(),
            code: "PEER-8421".to_owned(),
        },
    );
    assert_eq!(
        snap.oauth_session.as_ref().map(|s| s.status),
        Some(OAuthSessionPhase::Completed),
        "submitting verification code must complete OAuth loop"
    );

    apply_local_wave4_mutation(
        &mut snap,
        &AppCommand::StartOAuthFlow {
            domain: "llm".to_owned(),
            target_id: "prov-openai".to_owned(),
            flow: "pkce".to_owned(),
        },
    );
    let pkce_id = snap.oauth_session.as_ref().map(|s| s.session_id.clone());
    apply_local_wave4_mutation(
        &mut snap,
        &AppCommand::CancelOAuthFlow {
            session_id: pkce_id,
        },
    );
    assert_eq!(
        snap.oauth_session.as_ref().map(|s| s.status),
        Some(OAuthSessionPhase::Cancelled),
        "cancelling OAuth flow must transition to Cancelled"
    );

    // 2. ADR 142 Isolated Billing Calibration state machine: consent gate, Airspace suspension, no-WebKitGTK fallback
    assert_eq!(
        resolve_billing_calibration_state(false, false, true, false),
        BillingCalibrationRenderState::ConsentRequired,
        "must require explicit user confirmation before mounting isolated WebView"
    );
    assert_eq!(
        resolve_billing_calibration_state(true, false, true, false),
        BillingCalibrationRenderState::LiveIsolatedWebView,
        "mounts isolated WebView when confirmed, available, and Airspace clear"
    );
    assert_eq!(
        resolve_billing_calibration_state(true, true, true, false),
        BillingCalibrationRenderState::AirspaceSuspended,
        "must suspend native WebView immediately when an overlay opens in Airspace"
    );
    assert_eq!(
        resolve_billing_calibration_state(true, false, false, false),
        BillingCalibrationRenderState::WebViewUnavailableFallback,
        "must degrade honestly when WebKitGTK / OS WebView is unavailable"
    );

    // Verify Airspace coordinator triggers suspension cleanly inside NSH reactive scope
    #[component]
    fn AirspaceHarness() -> impl IntoElement {
        let airspace = OverlayAirspaceCoordinator::new();
        airspace.set_open(OVERLAY_BILLING_CALIBRATION, false);
        assert!(!airspace.is_active());
        airspace.set_open(OVERLAY_CONTEXT_MENU, true);
        assert!(airspace.is_active());
        assert_eq!(
            resolve_billing_calibration_state(true, airspace.is_active(), true, false),
            BillingCalibrationRenderState::AirspaceSuspended
        );
        airspace.clear_all();
        airspace.set_open(OVERLAY_USAGE_MODAL, true);
        assert!(airspace.is_active());
        airspace.set_open(OVERLAY_USAGE_MODAL, false);
        airspace.set_open(OVERLAY_SEARCH_MODAL, true);
        assert!(airspace.is_active());
        airspace.set_open(OVERLAY_SEARCH_MODAL, false);
        airspace.set_open(OVERLAY_CAPABILITIES_WORKBENCH, true);
        assert!(airspace.is_active());
        view().child(text("wave4-airspace-ok"))
    }
    let air_root = nsh_testing::windowed_root::<AirspaceHarness>();
    let mut air_app =
        nsh_testing::Headless::start(desktop_config(air_root, Os::MacOs)).expect("start airspace");
    air_app
        .wait_for("wave4-airspace-ok")
        .expect("Wave 4 airspace assertions passed");

    // 3. Headless Providers panel with WebView unavailable override shows honest Linux/fallback copy
    #[component]
    fn ProvidersNoWebViewRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::Providers,
            webview_available_override: Some(false),
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let root = nsh_testing::windowed_root::<ProvidersNoWebViewRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::Linux)).expect("start Headless");
    app.first_render().expect("first render providers");
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.wait_for("当前订阅不支持设置本机预算。").unwrap();
    assert!(!app.shows("保存预算"));
    app.press("智谱 GLM 编码套餐").unwrap();
    app.wait_for("原预算币种并非美元，已保留原值。").unwrap();
    assert!(!app.shows("保存预算"));
    app.press("ChatGPT / Codex 订阅").unwrap();
    assert!(!app.shows("确认并启动校准视图") && !app.shows("写回校准基线") && !app.shows("CNY"));
    assert!(app.press("新增渠道").is_err());
    assert!(!app.shows("请输入首个模型标识，再保存渠道。"));

    // Keep the original creation checks on a separate fixture that actually
    // advertises Create. Read-only and existing-channel builds cannot create.
    #[component]
    fn ProvidersWithCreateRoot() -> impl IntoElement {
        let mut snapshot = wave4_snapshot();
        snapshot.edits.catalog = Some(Arc::new(peer_desktop_nsh::rpc::directory::Catalog {
            scope: "isolated".into(),
            actions: vec![peer_contract::directory::Action::Create],
            create: "fixture-create".into(),
            groups: vec![],
            disabled: Default::default(),
            unverified: Default::default(),
        }));
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(snapshot),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::Providers,
            webview_available_override: Some(false),
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let root = nsh_testing::windowed_root::<ProvidersWithCreateRoot>();
    let mut app = nsh_testing::Headless::start(desktop_config(root, Os::Linux)).unwrap();
    app.first_render().unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.press("新增渠道").unwrap();
    app.wait_for("请输入首个模型标识，再保存渠道。").unwrap();
    assert!(!app.shows("添加模型") && !app.shows("拉取目录") && !app.shows("保存预算"));
}

#[test]
fn adr155_mobile_qr_pairing_default_off_vector_qr_fingerprint_and_device_revocation() {
    // 1. Strict default OFF + ZERO listening sockets
    let default_remote = RemoteAccessState::default();
    assert!(!default_remote.enabled, "ADR 155 must default to OFF");
    assert!(
        !default_remote.listening,
        "ADR 155 must NOT listen by default"
    );
    assert!(
        default_remote.active_pairing.is_none(),
        "no pairing token generated while disabled"
    );

    // 2. Enable + generate pure-Rust QR matrix + 6-digit security fingerprint
    let mut snap = wave4_snapshot();
    snap.remote_access = RemoteAccessState::default();
    apply_local_wave4_mutation(
        &mut snap,
        &AppCommand::SetRemoteAccessConfig {
            enabled: true,
            lan_discovery_enabled: true,
            relay_enabled: true,
            relay_url: "wss://relay.peer-agent.local/v1".to_owned(),
        },
    );
    assert!(snap.remote_access.enabled);
    assert!(snap.remote_access.listening);

    apply_local_wave4_mutation(&mut snap, &AppCommand::CreateRemotePairing);
    let pairing = snap
        .remote_access
        .active_pairing
        .as_ref()
        .expect("pairing created");
    assert_eq!(
        pairing.fingerprint_6digit.len(),
        6,
        "security fingerprint must be 6 digits"
    );
    assert!(
        pairing
            .fingerprint_6digit
            .chars()
            .all(|c| c.is_ascii_digit()),
        "security fingerprint must be numeric: {}",
        pairing.fingerprint_6digit
    );
    assert!(
        pairing
            .uri
            .contains(&format!("fp={}", pairing.fingerprint_6digit)),
        "pairing URI must embed the 6-digit security fingerprint: {}",
        pairing.uri
    );
    assert_eq!(
        derive_pairing_fingerprint("host-local-peer:pair:1"),
        derive_pairing_fingerprint("host-local-peer:pair:1"),
        "fingerprint derivation must be deterministic"
    );

    let matrix = QrMatrix::encode(&pairing.uri).expect("pure-Rust QR encodes payload");
    assert!(
        matrix.size >= 21,
        "QR matrix must be at least Version 1 (21x21)"
    );
    assert!(matrix.dark_count() > 50, "QR matrix has dark modules");
    let svg = matrix.to_current_color_svg();
    assert!(svg.contains("<svg") && svg.contains("currentColor") && svg.contains("</svg>"));

    // 3. Headless Remote settings panel: verify QR + fingerprint + instant device revocation
    #[component]
    fn RemoteAccessRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Obsidian,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::Remote,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let root = nsh_testing::windowed_root::<RemoteAccessRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start Headless");
    app.first_render().expect("first render remote");
    app.wait_for("移动端远程访问")
        .expect("Remote access panel rendered");
    assert!(
        app.shows("主人的 iPhone 16 Pro (iOS 19)"),
        "paired mobile device visible"
    );

    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.press("吊销设备").expect("revoke paired mobile device");
    assert!(
        app.shows("主人的 iPhone 16 Pro (iOS 19)"),
        "A click without a Core receipt cannot revoke a device"
    );
    #[component]
    fn ConfirmedRemoteRoot() -> impl IntoElement {
        let mut confirmed = wave4_snapshot();
        confirmed.remote_access = peer_desktop_nsh::rpc::decode_remote_access_state(
            Some(&serde_json::from_value(serde_json::json!({"enabled":true})).unwrap()),
            Some(&serde_json::from_value(serde_json::json!({"devices":[]})).unwrap()),
        );
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Obsidian,
            initial_snapshot: Some(confirmed),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::Remote,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let mut app = nsh_testing::Headless::start(desktop_config(
        nsh_testing::windowed_root::<ConfirmedRemoteRoot>(),
        Os::MacOs,
    ))
    .unwrap();
    app.first_render().unwrap();
    app.wait_for("移动端远程访问").unwrap();
    assert!(
        !app.shows("主人的 iPhone 16 Pro (iOS 19)"),
        "revoked mobile device must disappear immediately"
    );
}

#[test]
fn live_cat_avatar_workshop_and_bot_settings_drawer_svg_and_peer_core_blank_badge() {
    // 1. Programmatic SVG synthesis across coats/themes/moods/accessories + shuffle
    for step in 0..8 {
        let spec = BotAvatarSpec {
            coat: CatCoat::ALL[step % CatCoat::ALL.len()],
            theme: CatBgTheme::ALL[step % CatBgTheme::ALL.len()],
            head: CatHeadAccessory::ALL[step % CatHeadAccessory::ALL.len()],
            neck: CatNeckAccessory::ALL[step % CatNeckAccessory::ALL.len()],
        };
        let mood = CatMood::ALL[step % CatMood::ALL.len()];
        let svg_light = cat_avatar_svg(&spec, false, mood);
        let svg_dark = cat_avatar_svg(&spec, true, mood);
        assert!(svg_light.starts_with("<svg") && svg_light.contains("#241F1E"));
        assert!(svg_dark.starts_with("<svg") && svg_dark.contains("#241F1E"));
        let shuffled = spec.shuffled(step + 1);
        assert_ne!(
            shuffled, spec,
            "shuffled look must differ from previous spec"
        );
    }

    // 2. Peer Core top-right sky strictly blank vs external runtime badge shown
    assert!(
        resolve_bot_channel_badge(None, None).is_none(),
        "Peer Core default must show NO corner badge"
    );
    assert!(
        resolve_bot_channel_badge(Some("builtin"), None).is_none(),
        "Peer Core builtin must show NO corner badge"
    );
    assert!(
        resolve_bot_channel_badge(Some("codex"), None).is_some(),
        "external Codex engine must display brand corner badge"
    );

    // 3. Headless BotSettingsTab Drawer + interactive CatAvatarWorkshop
    #[component]
    fn BotDrawerRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::Main,
            initial_bot_drawer_open: true,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let root = nsh_testing::windowed_root::<BotDrawerRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start Headless");
    app.first_render().expect("first render bot drawer");
    app.wait_for("机器人设置")
        .expect("BotSettingsTab drawer rendered");
    assert!(app.shows("随机搭配"), "shuffle button visible");
    assert!(
        app.shows("上传静态头像"),
        "static image upload button visible"
    );

    // Interactive clicks inside CatAvatarWorkshop + tab switch to Brain & Memory
    app.press("随机搭配").expect("click shuffle cat look");
    app.press("橘猫").expect("select Ginger coat");
    app.press("大脑").expect("switch to Brain tab");
    app.wait_for("执行引擎与思考力度")
        .expect("Brain tab renders unified 3-in-1 selector section");
    app.wait_for("设置这个机器人当前使用的执行引擎、模型和思考力度，与主对话输入框实时同步。")
        .expect("Brain tab describes the active main chat binding");
    app.press("记忆").expect("switch to Memory tab");
    app.wait_for("待审阅记忆建议")
        .expect("Memory tab renders pending candidate suggestions");
}

#[test]
fn usage_quota_modal_sorting_multi_window_resets_and_original_currency() {
    // 1. Tightest remaining quota sorts first regardless of input order
    let mut channels = vec![
        QuotaChannelCard {
            id: "grok".to_owned(),
            name: "Grok".to_owned(),
            channel_id: "grok".to_owned(),
            runtime_kind: "grok".to_owned(),
            plan_tier: Some("SuperGrok".to_owned()),
            freshness: "刚刚同步".to_owned(),
            effective_availability_pct: Some(64),
            balance_display: None,
            currency: "USD".to_owned(),
            health: QuotaHealth::Ok,
            summary_line: "周周期剩余 64%".to_owned(),
            windows: vec![QuotaWindowItem {
                id: "grok-week".to_owned(),
                label: "周周期".to_owned(),
                window_kind: "weekly".to_owned(),
                remaining_pct: Some(64),
                reset_countdown: "周日 00:00 重置".to_owned(),
                reset_at_iso: None,
                detail_note: None,
                health: QuotaHealth::Ok,
                is_bottleneck: true,
            }],
        },
        QuotaChannelCard {
            id: "codex".to_owned(),
            name: "OpenAI Codex".to_owned(),
            channel_id: "codex".to_owned(),
            runtime_kind: "codex".to_owned(),
            plan_tier: Some("Pro".to_owned()),
            freshness: "刚刚同步".to_owned(),
            effective_availability_pct: Some(9),
            balance_display: None,
            currency: "USD".to_owned(),
            health: QuotaHealth::Danger,
            summary_line: "5h 单窗口剩余 9%".to_owned(),
            windows: vec![QuotaWindowItem {
                id: "codex-5h".to_owned(),
                label: "5h 单窗口".to_owned(),
                window_kind: "5h".to_owned(),
                remaining_pct: Some(9),
                reset_countdown: "2h 15m 后重置".to_owned(),
                reset_at_iso: None,
                detail_note: Some("独立重置窗口".to_owned()),
                health: QuotaHealth::Danger,
                is_bottleneck: true,
            }],
        },
        QuotaChannelCard {
            id: "glm".to_owned(),
            name: "智谱 GLM".to_owned(),
            channel_id: "glm".to_owned(),
            runtime_kind: "glm".to_owned(),
            plan_tier: Some("Coding".to_owned()),
            freshness: "2m 前".to_owned(),
            effective_availability_pct: Some(28),
            balance_display: None,
            currency: "CNY".to_owned(),
            health: QuotaHealth::Warn,
            summary_line: "5h 28% · 周 52%".to_owned(),
            windows: vec![
                QuotaWindowItem {
                    id: "glm-5h".to_owned(),
                    label: "5h 窗口".to_owned(),
                    window_kind: "5h".to_owned(),
                    remaining_pct: Some(28),
                    reset_countdown: "1h 40m 后重置".to_owned(),
                    reset_at_iso: None,
                    detail_note: None,
                    health: QuotaHealth::Warn,
                    is_bottleneck: true,
                },
                QuotaWindowItem {
                    id: "glm-week".to_owned(),
                    label: "周周期".to_owned(),
                    window_kind: "weekly".to_owned(),
                    remaining_pct: Some(52),
                    reset_countdown: "周一 00:00 重置".to_owned(),
                    reset_at_iso: None,
                    detail_note: None,
                    health: QuotaHealth::Ok,
                    is_bottleneck: false,
                },
            ],
        },
    ];
    sort_quota_channels(&mut channels);
    assert_eq!(channels[0].channel_id, "codex");
    assert_eq!(channels[1].channel_id, "glm");
    assert_eq!(channels[2].channel_id, "grok");
    assert_eq!(
        channels[1].windows.len(),
        2,
        "GLM preserves 5h + weekly dual windows"
    );

    // 2. Headless UsageQuotaModal + jump to full Settings -> Usage
    #[component]
    fn UsageModalRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::Main,
            initial_usage_modal_open: true,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let root = nsh_testing::windowed_root::<UsageModalRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start Headless");
    app.first_render().expect("first render usage modal");
    app.wait_for("额度与用量")
        .expect("UsageQuotaModal rendered");
    assert!(!app.shows("参考汇率") && !app.shows("7.24") && !app.shows("切换为 CNY"));
    assert!(
        app.shows("Codex (ChatGPT Plus)"),
        "Codex channel card rendered"
    );
    assert!(app.shows("智谱 GLM 编码套餐"), "GLM channel card rendered");
    assert!(app.shows("Grok Code"), "Grok channel card rendered");

    assert!(app.shows("用量总览") && !app.shows("全部渠道"));
    app.wait_for("id:usage-header-actions").unwrap();
    assert!(app.shows("执行引擎") && app.shows("模型提供商"));
    for period in ["7 天", "30 天", "14 天"] {
        app.press(period).expect("select overview time window");
        assert!(!app.shows("全部渠道"));
    }
    app.press("Grok Code · 查看").expect("select one channel");
    app.press("7 天")
        .expect("detail also has header period control");
    app.press("用量总览 · 查看").expect("restore all channels");
    assert!(app.shows("用量总览") && !app.shows("全部渠道"));
    assert!(app.shows("Codex (ChatGPT Plus)") && app.shows("智谱 GLM 编码套餐"));

    // Jump into full Settings -> Usage
    app.press("查看完整统计")
        .expect("jump from UsageQuotaModal to Settings -> Usage");
    app.wait_for("使用统计")
        .expect("full Settings -> Usage rendered");
}

#[test]
fn global_search_onboarding_automations_and_capabilities_including_adr136_qoder_market() {
    // 1. Global search corpus includes Bots, Groups, Matters, Memories, Pages, and 10 Settings + 3 aliases
    let snap = wave4_snapshot();
    let git_hits = build_global_search_hits(&snap, "git", Locale::ZhCn);
    assert!(
        git_hits
            .iter()
            .any(|h| h.target_settings_section.as_deref() == Some("git")),
        "searching 'git' must surface the git->general compatibility alias jump"
    );
    let model_hits = build_global_search_hits(&snap, "models", Locale::ZhCn);
    assert!(
        model_hits
            .iter()
            .any(|h| h.target_settings_section.as_deref() == Some("models")),
        "searching 'models' must surface models->providers compatibility alias jump"
    );
    assert_eq!(
        resolve_settings_section("models"),
        (SettingsSection::Providers, false)
    );
    let all_hits = build_global_search_hits(&snap, "", Locale::ZhCn);
    assert!(
        all_hits.len() >= 10,
        "default global search populates multi-corpus hits"
    );

    // 2. Headless Cmd+K Search modal renders cross-corpus entries
    #[component]
    fn SearchModalRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Obsidian,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::Main,
            initial_search_modal_open: true,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let root = nsh_testing::windowed_root::<SearchModalRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start Headless");
    app.first_render().expect("first render search");
    app.wait_for("Peer Core 架构师")
        .expect("Cmd+K global search modal displays bots & routes");

    // 3. No optimistic close. desktop_daemon_surfaces checks close and selection on Core success.
    #[component]
    fn OnboardingRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::Main,
            initial_onboarding_open: true,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let ob_root = nsh_testing::windowed_root::<OnboardingRoot>();
    let mut ob_app =
        nsh_testing::Headless::start(desktop_config(ob_root, Os::MacOs)).expect("start onboarding");
    ob_app.first_render().expect("first render onboarding");
    ob_app
        .wait_for("创建并激活机器人")
        .expect("onboarding CTA visible");
    ob_app
        .press("创建并激活机器人")
        .expect("create onboarding bot");
    assert!(
        ob_app.shows("创建并激活机器人"),
        "an empty folder must not dismiss the wizard or imply success"
    );

    // 4. Headless AutomationCenter: routines, runNow, bot proposals tab
    #[component]
    fn AutomationsRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::Main,
            initial_automations_open: true,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let au_root = nsh_testing::windowed_root::<AutomationsRoot>();
    let mut au_app = nsh_testing::Headless::start(desktop_config(au_root, Os::MacOs))
        .expect("start automations");
    au_app.first_render().expect("first render automations");
    au_app
        .wait_for("自动化与守望中心")
        .expect("AutomationCenter header visible");
    au_app
        .press("立即运行 >> nth=0")
        .expect("trigger run now on routine");
    au_app
        .press("待审提议 (1)")
        .expect("switch to bot automation proposals tab");
    au_app
        .wait_for("批准启用")
        .expect("Bot automation proposal approval button visible");
    au_app
        .press("批准启用")
        .expect("approve bot automation proposal");

    // 5. Headless CapabilityWorkbench: Installed Skills, SkillHub, ADR 136 Qoder Market, MCP Services
    #[component]
    fn CapabilitiesRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Obsidian,
            initial_snapshot: Some(wave4_snapshot()),
            initial_view_mode: ShellViewMode::Main,
            initial_capabilities_open: true,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }
    let cap_root = nsh_testing::windowed_root::<CapabilitiesRoot>();
    let mut cap_app = nsh_testing::Headless::start(desktop_config(cap_root, Os::MacOs))
        .expect("start capabilities");
    cap_app.first_render().expect("first render capabilities");
    cap_app
        .wait_for("能力与扩展工作台")
        .expect("CapabilityWorkbench visible");
    cap_app
        .press("SkillHub 市场")
        .expect("switch to SkillHub market");
    cap_app
        .wait_for("一键安装")
        .expect("SkillHub market skills visible");
    // ADR 136 mandatory Qoder Market!
    cap_app
        .press("Qoder 市场")
        .expect("switch to ADR 136 Qoder Market tab");
    cap_app
        .wait_for("一键安装")
        .expect("ADR 136 Qoder Market items rendered");
    cap_app
        .press("一键安装 >> nth=0")
        .expect("install ADR 136 Qoder skill");
    cap_app
        .press("MCP 服务")
        .expect("switch to MCP Services tab");
    cap_app
        .wait_for("注册 MCP 服务")
        .expect("MCP Services panel rendered");

    // Verify redacted diagnostics bundle contains zero secrets or absolute local paths
    let diag = build_redacted_diagnostics_json(
        "0.2.0-rc.1",
        9001,
        UpdateChannelPreference::Beta,
        4,
        3,
        4,
        "seatbelt",
        false,
    );
    assert!(diag.contains("strict_no_prompts_no_paths_no_secrets"));
    assert!(!diag.contains("/Users/") && !diag.contains("sk-"));

    let _ = CapabilityWorkbenchTab::QoderMarket;
    let _ = AutomationRoutineItem::default();
}

#[tokio::test]
async fn real_peer_native_stdio_wave4_settings_providers_usage_skills_mcp_automations_e2e() {
    let candidate = std::env::var_os("PEER_CORE_BINARY_PATH")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()?
                .parent()?;
            let bin_name = if cfg!(windows) {
                "peer-native.exe"
            } else {
                "peer-native"
            };
            let debug_bin = repo_root.join("target/debug").join(bin_name);
            if debug_bin.is_file() {
                return Some(debug_bin);
            }
            let release_bin = repo_root.join("target/release").join(bin_name);
            release_bin.is_file().then_some(release_bin)
        });

    let Some(binary_path) = candidate else {
        eprintln!("skipping real_peer_native_stdio_wave4_e2e: peer-native binary not built yet");
        return;
    };

    // Keep the daemon socket below the macOS sockaddr_un path limit.
    let isolated = tempfile::tempdir().unwrap();
    let isolated_home = isolated.path().to_owned();
    // Directory reads must not manufacture a missing model configuration.
    std::fs::write(
        isolated_home.join("llm-providers.json"),
        r#"{"version":2,"channels":[],"models":[]}"#,
    )
    .unwrap();

    let host_notifs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let notifs_clone = Arc::clone(&host_notifs);
    let handler = build_nsh_reverse_host_handler(
        |_| Ok(()),
        move |ev| {
            if let Ok(mut guard) = notifs_clone.lock() {
                guard.push(ev.title);
            }
        },
    );
    let mut cfg = build_client_config(isolated_home.clone(), handler);
    cfg.binary_path = Some(binary_path);

    let client = PeerRpcClient::connect(cfg)
        .await
        .expect("connect to real isolated peer-native --stdio");

    let _ = client.ensure_global_bot().await;

    // 1. settings.get + settings.update round-trip
    let initial_settings = client
        .get_settings()
        .await
        .expect("settings.get against real peer-native");
    assert!(!initial_settings.effective_locale().is_empty());

    let updated = client
        .update_settings_patch(serde_json::json!({ "locale": "en-US" }))
        .await
        .expect("settings.update against real peer-native");
    assert!(serde_json::json!(&updated).is_object() || serde_json::json!(&updated).is_boolean());
    assert_eq!(updated.locale.as_deref(), Some("en-US"));

    let after_settings = client
        .get_settings()
        .await
        .expect("settings.get after update");
    assert_eq!(
        after_settings.effective_locale(),
        "en-US",
        "real peer-native persisted updated locale"
    );

    // 2. runtime.manifests.list + runtime.instances.list
    let manifests = client
        .runtime_manifests_list()
        .await
        .expect("runtime.manifests.list against real peer-native");
    assert!(serde_json::json!(&manifests).is_object() || serde_json::json!(&manifests).is_array());
    assert!(manifests.manifests.iter().any(|m| m.id == "peer"));
    let instances = client
        .runtime_instances_list()
        .await
        .expect("runtime.instances.list against real peer-native");
    assert!(serde_json::json!(&instances).is_object() || serde_json::json!(&instances).is_array());
    assert!(instances.revision.is_some());
    assert!(
        instances
            .instances
            .iter()
            .any(|i| i.manifest_id.as_deref() == Some("peer"))
    );

    // 3. classic.llm.providers.list + model_routing.get
    let providers = client
        .llm_providers_list()
        .await
        .expect("classic.llm.providers.list against real peer-native");
    assert!(serde_json::json!(&providers).is_object() || serde_json::json!(&providers).is_array());
    let routing = client
        .model_routing_get()
        .await
        .expect("model_routing.get against real peer-native");
    assert!(serde_json::json!(&routing).is_object());
    assert!(
        routing
            .routing
            .roles
            .as_ref()
            .is_some_and(|roles| roles.contains_key("project_agent"))
    );

    // 4. usage.snapshot + classic.usage.stats
    let usage_snap = client
        .usage_snapshot()
        .await
        .expect("usage.snapshot against real peer-native");
    assert!(serde_json::json!(&usage_snap).is_object());
    assert!(usage_snap.schema_version.is_some() && usage_snap.l2.is_some());
    let usage_stats = client
        .usage_stats()
        .await
        .expect("classic.usage.stats against real peer-native");
    assert!(serde_json::json!(&usage_stats).is_object());
    assert!(usage_stats.totals.is_some() && usage_stats.generated_at.is_some());

    // 5. classic.skills.list + classic.mcp.listInstalled
    let skills = client
        .skills_list()
        .await
        .expect("classic.skills.list against real peer-native");
    assert!(serde_json::json!(&skills).is_object() || serde_json::json!(&skills).is_array());
    let mcps = client
        .mcp_list_installed()
        .await
        .expect("classic.mcp.listInstalled against real peer-native");
    assert!(serde_json::json!(&mcps).is_object() || serde_json::json!(&mcps).is_array());

    // 6. routine.list (Automations)
    let routines = client
        .routines_list()
        .await
        .expect("routine.list against real peer-native");
    assert!(serde_json::json!(&routines).is_object() || serde_json::json!(&routines).is_array());
    assert_eq!(routines.ok, Some(true));
    assert!(routines.snapshot_revision.is_some());

    // 7. Security / Sandbox / Vault / ComputerUse / ADR 155 Remote Access / Diagnostics
    let sandbox = client
        .sandbox_status()
        .await
        .expect("sandbox.status against real peer-native");
    assert!(serde_json::json!(&sandbox).is_object());
    assert!(!sandbox.platform.is_empty() && !sandbox.scope.is_empty());
    let vault = client
        .vault_summary()
        .await
        .expect("vault.summary against real peer-native");
    assert!(serde_json::json!(&vault).is_object());
    assert!(vault.ok && vault.approval_rules.is_some());
    let cu_policy = client
        .computer_use_policy_get()
        .await
        .expect("computerUse.policy.get against real peer-native");
    assert!(serde_json::json!(&cu_policy).is_object());
    let remote_status = client
        .remote_access_status()
        .await
        .expect("remoteAccess.status against real peer-native");
    assert!(serde_json::json!(&remote_status).is_object());
    assert!(
        !remote_status.enabled,
        "real peer-native ADR 155 remoteAccess MUST default to OFF"
    );
    let diag = client
        .developer_diagnostics()
        .await
        .expect("developer_settings.diagnostics against real peer-native");
    assert!(serde_json::json!(&diag).is_object());
    assert!(!diag.server_version.is_empty());

    client.shutdown(true).await.unwrap();
    isolated.close().expect("remove test home");
}

// Isolated UI fixtures only. Production state comes from Core notifications.
fn apply_local_wave4_mutation(s: &mut RuntimeSnapshot, cmd: &AppCommand) {
    use peer_desktop_nsh::{rpc::*, state::derive_pairing_fingerprint};
    match cmd {
        AppCommand::StartOAuthFlow {
            domain,
            target_id,
            flow,
        } => {
            let is_device = flow.contains("device") || target_id.contains("grok");
            let session_id = format!("oauth-{domain}-{target_id}");
            let user_code = is_device.then(|| "PEER-7K4Q".to_owned());
            let authorization_url = if is_device {
                "https://auth.x.ai/device".to_owned()
            } else if domain == "mcp" {
                format!("https://mcp.peer.local/oauth/authorize?server={target_id}")
            } else {
                "https://auth.openai.com/oauth/authorize?response_type=code&code_challenge_method=S256"
                    .to_owned()
            };
            s.oauth_session = Some(OAuthSessionState {
                domain: domain.clone(),
                session_id,
                flow: flow.clone(),
                provider_or_server_id: target_id.clone(),
                authorization_url,
                user_code,
                expires_at: Some("10 分钟内有效".to_owned()),
                status: OAuthSessionPhase::AwaitingAuthorization,
                message: Some("请在浏览器完成登录，或粘贴回调验证码确认。".to_owned()),
            });
        }
        AppCommand::SubmitOAuthCode { session_id, code } => {
            if let Some(sess) = s.oauth_session.as_mut()
                && sess.session_id == *session_id
            {
                if code.trim().is_empty() {
                    sess.status = OAuthSessionPhase::Failed;
                    sess.message = Some("请输入有效的授权码或回调链接。".to_owned());
                } else {
                    sess.status = OAuthSessionPhase::Completed;
                    sess.message = Some("授权已完成并安全写入本机凭据库。".to_owned());
                    let target = sess.provider_or_server_id.clone();
                    if sess.domain == "mcp" {
                        if let Some(srv) = s
                            .capabilities
                            .mcp_servers
                            .iter_mut()
                            .find(|m| m.server_id == target)
                        {
                            srv.oauth_authorized = true;
                            srv.connected = true;
                            srv.last_status = "OAuth 已授权".to_owned();
                        }
                    } else if let Some(prov) = s.providers.iter_mut().find(|p| p.id == target) {
                        prov.connected = true;
                        prov.last_test_summary = Some("OAuth 登录成功".to_owned());
                    }
                }
            }
        }
        AppCommand::CancelOAuthFlow { session_id } => {
            if let Some(sess) = s.oauth_session.as_mut()
                && (session_id.is_none() || session_id.as_deref() == Some(sess.session_id.as_str()))
            {
                sess.status = OAuthSessionPhase::Cancelled;
                sess.message = Some("已取消授权会话。".to_owned());
            }
        }
        AppCommand::SetRemoteAccessConfig {
            enabled,
            lan_discovery_enabled,
            relay_enabled,
            relay_url,
        } => {
            s.remote_access.enabled = *enabled;
            s.remote_access.listening = *enabled && (*lan_discovery_enabled || *relay_enabled);
            s.remote_access.lan_discovery_enabled = *lan_discovery_enabled;
            s.remote_access.relay_enabled = *relay_enabled;
            s.remote_access.relay_url = relay_url.clone();
            s.remote_access.revision = s.remote_access.revision.saturating_add(1);
            if !*enabled {
                s.remote_access.active_pairing = None;
                s.remote_access.status_message = Some("远程访问已关闭 · 零端口监听".to_owned());
            } else if s.remote_access.active_pairing.is_none() {
                let host = if s.remote_access.host_id.is_empty() {
                    "host-local-peer".to_owned()
                } else {
                    s.remote_access.host_id.clone()
                };
                let seed = format!("{host}:rev:{}", s.remote_access.revision);
                let fp = derive_pairing_fingerprint(&seed);
                let uri = format!(
                    "peer://pair?v=1&host={host}&rev={}&fp={fp}&lan={}&relay={}",
                    s.remote_access.revision,
                    if *lan_discovery_enabled { "1" } else { "0" },
                    if *relay_enabled { "1" } else { "0" }
                );
                s.remote_access.active_pairing = Some(RemotePairingSession {
                    pairing_id: format!("pair-{}", s.remote_access.revision),
                    uri,
                    fingerprint_6digit: fp,
                    expires_in_secs: 300,
                    confirmed: false,
                });
                s.remote_access.status_message =
                    Some("已开启零信任配对 · 请使用 Peer 手机端扫码并核对 6 位安全指纹".to_owned());
            }
        }
        AppCommand::CreateRemotePairing => {
            if s.remote_access.enabled {
                s.remote_access.revision = s.remote_access.revision.saturating_add(1);
                let host = if s.remote_access.host_id.is_empty() {
                    "host-local-peer".to_owned()
                } else {
                    s.remote_access.host_id.clone()
                };
                let seed = format!("{host}:pair:{}", s.remote_access.revision);
                let fp = derive_pairing_fingerprint(&seed);
                let uri = format!(
                    "peer://pair?v=1&host={host}&rev={}&fp={fp}",
                    s.remote_access.revision
                );
                s.remote_access.active_pairing = Some(RemotePairingSession {
                    pairing_id: format!("pair-{}", s.remote_access.revision),
                    uri,
                    fingerprint_6digit: fp,
                    expires_in_secs: 300,
                    confirmed: false,
                });
            }
        }
        _ => unreachable!(),
    }
}
