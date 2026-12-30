use super::*;
use crate::{
    state::apply_wave1_verification_fixture,
    ui::shell::{ShellProps, peer_shell_with_bridge},
};
use nsh_core::geometry::Size;
use std::sync::OnceLock;

#[test]
fn boot_hides_empty_shell_then_releases_clock_and_restores_split() {
    static B: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();
    let bridge = B.get_or_init(RuntimeBridge::new_isolated);
    #[component]
    fn BootShell() -> impl IntoElement {
        peer_shell_with_bridge(ShellProps::default(), B.get().unwrap().clone())
    }
    let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<BootShell>());
    config.viewport = Size::new(px(1280.), px(860.));
    let started = std::time::Instant::now();
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("正在启动…").unwrap();
    let boot = started.elapsed();
    assert!(!app.shows("尚无机器人") && !app.shows("选择一位机器人开始协作"));
    assert!(DRIVERS.get() <= 1);
    bridge.update_snapshot(|s| s.last_error = Some("连接超时".into()));
    app.wait_for("重试连接").unwrap();
    assert_eq!(DRIVERS.get(), 0);
    bridge.update_snapshot(|s| s.last_error = None);
    app.wait_for("正在启动…").unwrap();
    let retry = started.elapsed();
    bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    let ready = started.elapsed();
    let gone = app.wait_for_gone("正在启动…", Duration::from_secs(4));
    eprintln!(
        "startup headless boot={boot:?} retry={retry:?} ready={ready:?} wait={:?} gone={}",
        started.elapsed() - ready,
        gone.is_ok()
    );
    gone.unwrap();
    app.wait_for("展开为全宽").unwrap();
    assert_eq!(DRIVERS.get(), 0);
    assert!(app.shows("Peer"));
    app.press("展开为全宽").unwrap();
    app.wait_for("还原分栏").unwrap();
    app.press("还原分栏").unwrap();
    app.wait_for("展开为全宽").unwrap();
    assert_eq!(DRIVERS.get(), 0);
}

#[test]
fn first_read_positive_manual_reduce_motion_exits_splash_with_zero_timers() {
    static B_REDUCED: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();
    let bridge = B_REDUCED.get_or_init(RuntimeBridge::new_isolated);
    #[component]
    fn ReducedBootShell() -> impl IntoElement {
        peer_shell_with_bridge(ShellProps::default(), B_REDUCED.get().unwrap().clone())
    }
    let mut config =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ReducedBootShell>());
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(1280.), px(860.));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("正在启动…").unwrap();
    assert_eq!(DRIVERS.get(), 0);
    bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app.wait_for_gone("正在启动…", Duration::from_secs(2))
        .unwrap();
    app.wait_for("展开为全宽").unwrap();
    assert_eq!(DRIVERS.get(), 0);
}

#[test]
fn r4_startup_still_aligns_with_system_and_manual_reduce_motion_preserving_normal_durations() {
    assert_eq!(INTRO, 560.);
    assert_eq!(REVEAL, 680.);
    assert!(!startup_is_still(
        crate::ui::motion::is_reduced_from(false, false, false),
        false
    ));
    assert!(startup_is_still(
        crate::ui::motion::is_reduced_from(true, false, false),
        false
    ));
    assert!(startup_is_still(
        crate::ui::motion::is_reduced_from(false, true, false),
        false
    ));
    assert!(startup_is_still(
        crate::ui::motion::is_reduced_from(false, false, false),
        true
    ));
}

#[test]
fn r4_boot_overlay_consumes_input_until_ready_and_never_sends_messages() {
    static B_CONSUME: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();
    let bridge = B_CONSUME.get_or_init(RuntimeBridge::new_isolated);
    let mut commands = bridge.test_worker();
    #[component]
    fn ConsumeBootShell() -> impl IntoElement {
        peer_shell_with_bridge(ShellProps::default(), B_CONSUME.get().unwrap().clone())
    }
    let mut config =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ConsumeBootShell>());
    config.viewport = Size::new(px(1280.), px(860.));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("正在启动…").unwrap();
    // While not ready, key input is consumed by boot guard and never dismisses splash or sends messages.
    app.press_key("Enter").unwrap();
    assert!(app.shows("正在启动…"));
    while let Ok(cmd) = commands.try_recv() {
        assert!(
            !matches!(
                cmd,
                crate::state::AppCommand::SendBotMessage { .. }
                    | crate::state::AppCommand::RetryInput(..)
                    | crate::state::AppCommand::RetryBotTurn { .. }
            ),
            "boot overlay must never leak input into message sends: {cmd:?}"
        );
    }
    bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    // Once ready, pressing Enter triggers `boot.skip()` and releases the timer cleanly.
    app.press_key("Enter").unwrap();
    app.wait_for_gone("正在启动…", Duration::from_secs(2))
        .unwrap();
    assert_eq!(DRIVERS.get(), 0);
}

#[test]
fn r2_f9_engine_thread_probe_normal_motion_nonzero_and_isolated_reduce_motion_zero() {
    use crate::ui::motion::SystemReduceMotionOverride;
    use std::sync::{Mutex, atomic::Ordering};

    // 1. Positive control: normal motion (isolated from host OS Reduce Motion) starts real
    // interval timer on the NSH engine thread (started >= 1, active == 1), pauses on error,
    // resumes on clear, and drops to active == 0 when splash finishes.
    static NORMAL_CTX: Mutex<Option<(Arc<RuntimeBridge>, StartupFrameProbe)>> = Mutex::new(None);
    let normal_bridge = RuntimeBridge::new_isolated();
    let normal_probe = StartupFrameProbe::default();
    *NORMAL_CTX.lock().unwrap() = Some((normal_bridge.clone(), normal_probe.clone()));

    #[component]
    fn NormalMotionBootShell() -> impl IntoElement {
        let (bridge, probe) = NORMAL_CTX.lock().unwrap().clone().unwrap();
        provide_context(SystemReduceMotionOverride(false));
        provide_context(probe);
        peer_shell_with_bridge(ShellProps::default(), bridge)
    }

    let mut cfg_normal =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<NormalMotionBootShell>());
    cfg_normal.environment.reduce_motion = false;
    cfg_normal.viewport = Size::new(px(1280.), px(860.));
    let mut app_normal = nsh_testing::Headless::start(cfg_normal).unwrap();
    app_normal.first_render().unwrap();
    app_normal.wait_for("正在启动…").unwrap();
    assert!(
        normal_probe.started.load(Ordering::SeqCst) >= 1,
        "F9 positive control: normal motion must start a real display-frame driver"
    );
    assert_eq!(
        normal_probe.active.load(Ordering::SeqCst),
        1,
        "F9 positive control: normal motion must keep exactly 1 active timer during splash"
    );

    normal_bridge.update_snapshot(|s| s.last_error = Some("连接超时".into()));
    app_normal.wait_for("重试连接").unwrap();
    assert_eq!(normal_probe.active.load(Ordering::SeqCst), 0);

    normal_bridge.update_snapshot(|s| s.last_error = None);
    app_normal.wait_for("正在启动…").unwrap();
    assert!(normal_probe.started.load(Ordering::SeqCst) >= 2);
    assert_eq!(normal_probe.active.load(Ordering::SeqCst), 1);

    normal_bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app_normal
        .wait_for_gone("正在启动…", Duration::from_secs(4))
        .unwrap();
    assert_eq!(normal_probe.active.load(Ordering::SeqCst), 0);

    // 2. Isolated system reduce-motion (host-independent via SystemReduceMotionOverride(true),
    // manual reduce_motion = false): real engine-thread probe stays 0 started / 0 active.
    static SYS_RED_CTX: Mutex<Option<(Arc<RuntimeBridge>, StartupFrameProbe)>> = Mutex::new(None);
    let sys_bridge = RuntimeBridge::new_isolated();
    let sys_probe = StartupFrameProbe::default();
    *SYS_RED_CTX.lock().unwrap() = Some((sys_bridge.clone(), sys_probe.clone()));

    #[component]
    fn SystemReducedBootShell() -> impl IntoElement {
        let (bridge, probe) = SYS_RED_CTX.lock().unwrap().clone().unwrap();
        provide_context(SystemReduceMotionOverride(true));
        provide_context(probe);
        peer_shell_with_bridge(ShellProps::default(), bridge)
    }

    let mut cfg_sys =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<SystemReducedBootShell>());
    cfg_sys.environment.reduce_motion = false;
    cfg_sys.viewport = Size::new(px(1280.), px(860.));
    let mut app_sys = nsh_testing::Headless::start(cfg_sys).unwrap();
    app_sys.first_render().unwrap();
    app_sys.wait_for("正在启动…").unwrap();
    assert_eq!(sys_probe.started.load(Ordering::SeqCst), 0);
    assert_eq!(sys_probe.active.load(Ordering::SeqCst), 0);
    sys_bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app_sys
        .wait_for_gone("正在启动…", Duration::from_secs(2))
        .unwrap();
    assert_eq!(sys_probe.started.load(Ordering::SeqCst), 0);
    assert_eq!(sys_probe.active.load(Ordering::SeqCst), 0);

    // 3. Isolated manual reduce-motion (SystemReduceMotionOverride(false), manual = true):
    // real engine-thread probe stays 0 started / 0 active and exits immediately on ready.
    static MAN_RED_CTX: Mutex<Option<(Arc<RuntimeBridge>, StartupFrameProbe)>> = Mutex::new(None);
    let man_bridge = RuntimeBridge::new_isolated();
    let man_probe = StartupFrameProbe::default();
    *MAN_RED_CTX.lock().unwrap() = Some((man_bridge.clone(), man_probe.clone()));

    #[component]
    fn ManualReducedBootShell() -> impl IntoElement {
        let (bridge, probe) = MAN_RED_CTX.lock().unwrap().clone().unwrap();
        provide_context(SystemReduceMotionOverride(false));
        provide_context(probe);
        peer_shell_with_bridge(ShellProps::default(), bridge)
    }

    let mut cfg_man =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ManualReducedBootShell>());
    cfg_man.environment.reduce_motion = true;
    cfg_man.viewport = Size::new(px(1280.), px(860.));
    let mut app_man = nsh_testing::Headless::start(cfg_man).unwrap();
    app_man.first_render().unwrap();
    app_man.wait_for("正在启动…").unwrap();
    assert_eq!(man_probe.started.load(Ordering::SeqCst), 0);
    assert_eq!(man_probe.active.load(Ordering::SeqCst), 0);
    man_bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app_man
        .wait_for_gone("正在启动…", Duration::from_secs(2))
        .unwrap();
    assert_eq!(man_probe.started.load(Ordering::SeqCst), 0);
    assert_eq!(man_probe.active.load(Ordering::SeqCst), 0);
}

#[test]
fn r2_f9_boot_overlay_click_and_ready_enter_escape_consume_without_resend() {
    use crate::ui::motion::SystemReduceMotionOverride;
    use std::sync::{Mutex, atomic::Ordering};

    fn assert_no_message_send(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::state::AppCommand>,
    ) {
        while let Ok(cmd) = rx.try_recv() {
            assert!(
                !matches!(
                    cmd,
                    crate::state::AppCommand::SendBotMessage { .. }
                        | crate::state::AppCommand::RetryInput(..)
                        | crate::state::AppCommand::RetryBotTurn { .. }
                ),
                "F9: boot overlay dismiss must never resend or dispatch message: {cmd:?}"
            );
        }
    }

    // 1. Clicking boot-overlay before ready does not dismiss; clicking after ready skips immediately.
    static CLICK_CTX: Mutex<Option<(Arc<RuntimeBridge>, StartupFrameProbe)>> = Mutex::new(None);
    let click_bridge = RuntimeBridge::new_isolated();
    let mut click_cmds = click_bridge.test_worker();
    let click_probe = StartupFrameProbe::default();
    *CLICK_CTX.lock().unwrap() = Some((click_bridge.clone(), click_probe.clone()));

    #[component]
    fn ClickBootShell() -> impl IntoElement {
        let (bridge, probe) = CLICK_CTX.lock().unwrap().clone().unwrap();
        provide_context(SystemReduceMotionOverride(false));
        provide_context(probe);
        peer_shell_with_bridge(ShellProps::default(), bridge)
    }

    let mut cfg_click =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ClickBootShell>());
    cfg_click.environment.reduce_motion = false;
    cfg_click.viewport = Size::new(px(1280.), px(860.));
    let mut app_click = nsh_testing::Headless::start(cfg_click).unwrap();
    app_click.first_render().unwrap();
    app_click.wait_for("id:boot-overlay").unwrap();
    assert_eq!(click_probe.active.load(Ordering::SeqCst), 1);

    app_click.press("id:boot-overlay").unwrap();
    app_click.wait(Duration::from_millis(60)).unwrap();
    assert!(app_click.shows("正在启动…"));
    assert_eq!(click_probe.active.load(Ordering::SeqCst), 1);
    assert_no_message_send(&mut click_cmds);

    click_bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app_click.wait_for("id:left-roster-shell").unwrap();
    assert!(
        app_click
            .screen()
            .layout("id:boot-overlay")
            .ok()
            .flatten()
            .is_some(),
        "F9: boot-overlay must still be mounted right after ready under normal motion"
    );
    app_click.press("id:boot-overlay").unwrap();
    app_click
        .wait_for_gone("id:boot-overlay", Duration::from_millis(400))
        .unwrap();
    assert_eq!(click_probe.active.load(Ordering::SeqCst), 0);
    app_click.wait(Duration::from_millis(60)).unwrap();
    assert_no_message_send(&mut click_cmds);

    // 2. Ready + Enter dismisses splash, consumes the key, stops frame driver, and never sends messages.
    static ENTER_CTX: Mutex<Option<(Arc<RuntimeBridge>, StartupFrameProbe)>> = Mutex::new(None);
    let enter_bridge = RuntimeBridge::new_isolated();
    let mut enter_cmds = enter_bridge.test_worker();
    let enter_probe = StartupFrameProbe::default();
    *ENTER_CTX.lock().unwrap() = Some((enter_bridge.clone(), enter_probe.clone()));

    #[component]
    fn EnterBootShell() -> impl IntoElement {
        let (bridge, probe) = ENTER_CTX.lock().unwrap().clone().unwrap();
        provide_context(SystemReduceMotionOverride(false));
        provide_context(probe);
        peer_shell_with_bridge(ShellProps::default(), bridge)
    }

    let mut cfg_enter =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<EnterBootShell>());
    cfg_enter.environment.reduce_motion = false;
    cfg_enter.viewport = Size::new(px(1280.), px(860.));
    let mut app_enter = nsh_testing::Headless::start(cfg_enter).unwrap();
    app_enter.first_render().unwrap();
    app_enter.wait_for("id:boot-overlay").unwrap();
    assert_eq!(enter_probe.active.load(Ordering::SeqCst), 1);

    app_enter.press_key("Enter").unwrap();
    assert!(app_enter.shows("正在启动…"));
    assert_no_message_send(&mut enter_cmds);

    enter_bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app_enter.wait_for("id:left-roster-shell").unwrap();
    assert!(
        app_enter
            .screen()
            .layout("id:boot-overlay")
            .ok()
            .flatten()
            .is_some(),
        "F9: boot-overlay must still be mounted right after ready under normal motion"
    );
    app_enter.press_key("Enter").unwrap();
    app_enter
        .wait_for_gone("id:boot-overlay", Duration::from_millis(400))
        .unwrap();
    assert_eq!(enter_probe.active.load(Ordering::SeqCst), 0);
    app_enter.wait(Duration::from_millis(60)).unwrap();
    assert_no_message_send(&mut enter_cmds);

    // 3. Ready + Escape consumes the dismiss keypress on boot.skip() so an underlying open
    // bot-drawer is NOT closed on the same keypress, while a second Escape closes it.
    static ESC_CTX: Mutex<Option<(Arc<RuntimeBridge>, StartupFrameProbe)>> = Mutex::new(None);
    let esc_bridge = RuntimeBridge::new_isolated();
    let esc_probe = StartupFrameProbe::default();
    *ESC_CTX.lock().unwrap() = Some((esc_bridge.clone(), esc_probe.clone()));

    #[component]
    fn EscapeBootShell() -> impl IntoElement {
        let (bridge, probe) = ESC_CTX.lock().unwrap().clone().unwrap();
        provide_context(SystemReduceMotionOverride(false));
        provide_context(probe);
        peer_shell_with_bridge(
            ShellProps {
                initial_bot_drawer_open: true,
                ..ShellProps::default()
            },
            bridge,
        )
    }

    let mut cfg_esc =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<EscapeBootShell>());
    cfg_esc.environment.reduce_motion = false;
    cfg_esc.viewport = Size::new(px(1280.), px(860.));
    let mut app_esc = nsh_testing::Headless::start(cfg_esc).unwrap();
    app_esc.first_render().unwrap();
    app_esc.wait_for("id:boot-overlay").unwrap();
    assert_eq!(esc_probe.active.load(Ordering::SeqCst), 1);

    esc_bridge.update_snapshot(|s| {
        apply_wave1_verification_fixture(s);
        s.connected = true;
        s.ready = true;
    });
    app_esc.wait_for("id:bot-drawer").unwrap();
    assert!(
        app_esc
            .screen()
            .layout("id:boot-overlay")
            .ok()
            .flatten()
            .is_some(),
        "F9: boot-overlay must still be mounted right after ready under normal motion"
    );

    app_esc.press_key("Escape").unwrap();
    app_esc
        .wait_for_gone("id:boot-overlay", Duration::from_millis(400))
        .unwrap();
    assert_eq!(esc_probe.active.load(Ordering::SeqCst), 0);
    app_esc.wait(Duration::from_millis(80)).unwrap();
    assert!(
        app_esc
            .screen()
            .layout("id:bot-drawer")
            .ok()
            .flatten()
            .is_some(),
        "F9: first Escape after ready must be consumed by boot.skip() without closing bot-drawer"
    );

    app_esc.press_key("Escape").unwrap();
    app_esc
        .wait_for_gone("id:bot-drawer", Duration::from_secs(2))
        .unwrap();
}
