//! The main window and the native helper share the same action owner.
use super::*;
use crate::{
    platform::permissions::{self, GuideRequest},
    state::RuntimeBridge,
};
use std::sync::Arc;

type Run = Arc<dyn Fn(GuideRequest) -> Result<Option<OsPermissionSnapshot>, String> + Send + Sync>;
#[derive(Clone)]
pub(crate) struct Guide {
    pub open: Signal<bool>,
    pub note: Signal<String>,
    busy: Signal<bool>,
    run: Run,
}
impl Guide {
    pub fn new(open: Signal<bool>, embedded: bool) -> Self {
        Self {
            open,
            note: signal(String::new()),
            busy: signal(false),
            run: Arc::new(move |action| {
                // Embedded capture must never open applications or settings.
                if embedded && !matches!(action, GuideRequest::Probe(..)) {
                    return Err("当前预览模式无法直接打开系统窗口".into());
                }
                permissions::run_guide_request(action)
            }),
        }
    }
    pub fn dispatch(&self, bridge: &Arc<RuntimeBridge>, action: FdaGuideAction) {
        use FdaGuideAction::*;
        match action {
            TogglePopup => return self.open.update(|o| *o = !*o),
            Dismiss => return self.open.set(false),
            _ => {}
        }
        let snapshot = bridge.snapshot();
        let zh = snapshot.locale.starts_with("zh");
        let choose = move |a: &'static str, b: &'static str| if zh { a } else { b };
        if self.busy.get_untracked() {
            self.note
                .set(choose("正在处理，请稍候…", "Please wait for the current action…").into());
            return;
        }
        let request = match action {
            RecheckPermissions => Ok(GuideRequest::Probe(
                snapshot.os_permissions.notifications_state,
                zh,
            )),
            OpenSystemSettings => permissions::settings_request(&snapshot.os_permissions.platform),
            RevealAppInFinder => permissions::reveal_request(&snapshot.os_permissions),
            _ => unreachable!(),
        };
        let prefix = choose("操作失败", "Action failed");
        let Ok(request) = request else {
            self.note.set(format!(
                "{prefix} · {}",
                choose(
                    "找不到应用位置，或当前系统不支持直接打开权限设置",
                    "Could not locate the app, or this system cannot open the permission pane directly"
                )
            ));
            return;
        };
        self.busy.set(true);
        self.note.set(
            match action {
                RecheckPermissions => choose("正在复检权限…", "Rechecking access…"),
                _ => choose("正在打开…", "Opening…"),
            }
            .into(),
        );
        let run = self.run.clone();
        let note = self.note;
        let busy = self.busy;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let b = bridge.clone();
        let _thread = std::thread::Builder::new()
            .name("permission-guide".into())
            .spawn(move || {
                let result = run(request);
                if let Ok(Some(probe)) = &result {
                    b.update_snapshot(|s| s.os_permissions = probe.clone());
                }
                let _ = tx.send(result);
            });
        let _job = spawn(async move {
            let result = match rx.await {
                Ok(Ok(Some(probe))) => {
                    let label = probe.fda_state.label(zh);
                    if zh {
                        format!("已复检 · 完全磁盘访问{label}")
                    } else {
                        format!("Rechecked · Full Disk Access {label}")
                    }
                }
                Ok(Ok(None)) if action == OpenSystemSettings => choose(
                    "已打开系统设置 · 完全磁盘访问",
                    "Opened Full Disk Access in System Settings",
                )
                .into(),
                Ok(Ok(None)) => choose("已定位 Peer Agent", "Located Peer Agent").into(),
                Ok(Err(e)) => format!("{prefix} · {e}"),
                Err(_) => format!(
                    "{prefix} · {}",
                    choose("操作中断，请重试", "Interrupted. Try again.")
                ),
            };
            let time = chrono::Local::now().format("%H:%M:%S").to_string();
            note.try_set(format!("{time}  {result}"));
            busy.try_set(false);
        });
    }
}

// In the embedded AppView there is no Window host. Render the same compact
// content in its sole offscreen surface without opening an OS window.
pub(crate) fn embedded(
    guide: Guide,
    bridge: Arc<RuntimeBridge>,
    theme: Signal<FrostTheme>,
    snapshot: Signal<crate::state::RuntimeSnapshot>,
) -> impl IntoElement {
    let open = guide.open;
    when(
        move || open.get(),
        move || {
            let g = guide.clone();
            let b = bridge.clone();
            crate::ui::controls::PeerOverlayBackdrop::scrim(theme, move || open.set(false))
                .color(move || theme.get().palette().graphite_base.opacity(0.16))
                .wrap_modal(
                    if snapshot.with_untracked(|s| s.locale.starts_with("zh")) {
                        "完全磁盘访问权限"
                    } else {
                        "Full Disk Access"
                    },
                    dynamic(move || {
                        let g = g.clone();
                        let b = b.clone();
                        let s = snapshot.get();
                        fda_drag_guide_card(
                            &s.os_permissions,
                            theme.get(),
                            s.locale.starts_with("zh"),
                            true,
                            move |a| g.dispatch(&b, a),
                        )
                        .w(px(FDA_GUIDE_POPUP_WIDTH))
                    }),
                )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::permissions::{MACOS_FDA_SETTINGS_URL, resolve_fda_drag_target};
    use nsh_testing::Headless;
    use std::{path::Path, sync::Mutex, time::Duration};
    static CALLS: Mutex<Vec<GuideRequest>> = Mutex::new(Vec::new());
    #[component]
    fn HelperHarness() -> impl IntoElement {
        let open = signal(false);
        let mut g = Guide::new(open, true);
        let bridge = RuntimeBridge::new_isolated();
        bridge.set_embedded_capture(true);
        bridge.update_snapshot(|s| {
            s.locale = "zh-CN".into();
            s.os_permissions.platform = "macos".into();
            s.os_permissions.fda_state = PermissionState::Blocked;
            s.os_permissions.drag_target = resolve_fda_drag_target(
                "macos",
                Some(Path::new(
                    "/tmp/Example App.app/Contents/MacOS/peer-desktop",
                )),
            );
        });
        g.run = Arc::new(move |request| {
            CALLS.lock().unwrap().push(request.clone());
            match request {
                GuideRequest::Open(_) => Ok(None),
                GuideRequest::Probe(notifications, zh) => {
                    let mut s =
                        permissions::probe_os_permissions("linux", None, None, notifications, zh);
                    s.fda_state = PermissionState::Granted;
                    s.platform = "macos".into();
                    s.drag_target = resolve_fda_drag_target(
                        "macos",
                        Some(Path::new(
                            "/tmp/Example App.app/Contents/MacOS/peer-desktop",
                        )),
                    );
                    s.items[0].state = PermissionState::Granted;
                    Ok(Some(s))
                }
            }
        });
        let note = g.note;
        let perms = signal(bridge.snapshot().os_permissions);
        let b = bridge.clone();
        effect(move || {
            // The worker can publish the new snapshot before the pending
            // note is drawn. Rebuild the card only for a completed probe.
            if note.get().contains("已复检") {
                perms.set(b.snapshot().os_permissions);
            }
        });
        let callback: Rc<dyn Fn(FdaGuideAction)> = {
            let g = g.clone();
            Rc::new(move |a| g.dispatch(&bridge, a))
        };
        let card = callback.clone();
        let inner = g.clone();
        let main = window().id("main").content(move || {
            provide_context(inner.clone());
            let card = card.clone();
            dynamic(move || {
                let cb = card.clone();
                fda_drag_guide_card(&perms.get(), FrostTheme::Paper, true, false, move |a| cb(a))
            })
        });
        view().child(main).child(fda_guide_popup_window(
            g,
            open,
            signal(FrostTheme::Paper),
            perms,
            signal(true),
            callback,
        ))
    }

    #[test]
    fn card_and_native_helper_dispatch_checked_actions() {
        let mut config = nsh_engine::EngineConfig::new(
            nsh_engine::Root::of::<HelperHarness>()
                .capabilities_json(crate::ui::canvas::CANVAS_CAPABILITIES_JSON),
        );
        config.environment.os = nsh_core::platform::Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        for target in ["card", "guide"] {
            if target == "guide" {
                app.press("浮窗引导").unwrap();
                app.wait_for("关闭引导浮窗").unwrap();
                assert!(
                    app.window_ids()
                        .unwrap()
                        .iter()
                        .any(|s| s == "fda-guide-popup")
                );
            }
            for (op, success) in [
                ("reveal", "已定位 Peer Agent"),
                ("settings", "已打开系统设置"),
                ("probe", "已复检"),
            ] {
                app.wait(Duration::from_millis(125)).unwrap();
                app.press(&format!("id:{target}-{op}")).unwrap();
                // The mock assistant runs off-thread. Wait for the checked
                // response, not a fixed 75 ms scheduling assumption.
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while !app
                    .screen()
                    .texts()
                    .iter()
                    .any(|t| t.contains(success) && t.as_bytes().get(2) == Some(&b':'))
                {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "{target} {op} {:?}",
                        app.screen().texts()
                    );
                    app.wait(Duration::from_millis(16)).unwrap();
                }
            }
            app.wait_for("已授权").unwrap();
        }
        app.press("关闭引导浮窗").unwrap();
        app.wait_for_gone("关闭引导浮窗", Duration::from_secs(1))
            .unwrap();
        let calls = CALLS.lock().unwrap();
        assert_eq!(calls.len(), 6);
        for requests in calls.as_chunks::<3>().0 {
            let [
                GuideRequest::Open(finder),
                GuideRequest::Open(settings),
                GuideRequest::Probe(_, true),
            ] = requests
            else {
                panic!("unexpected calls")
            };
            assert_eq!(finder.program, "/usr/bin/open");
            assert_eq!(finder.args, ["-R", "/tmp/Example App.app"]);
            assert_eq!(settings.program, "/usr/bin/open");
            assert_eq!(settings.args, [MACOS_FDA_SETTINGS_URL]);
        }
    }
}
