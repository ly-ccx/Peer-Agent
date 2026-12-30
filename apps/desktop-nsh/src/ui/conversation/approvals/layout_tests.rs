use super::*;
use crate::{
    state::{RuntimeSnapshot, approvals::Pending},
    ui::i18n::Locale,
};
use nsh_core::geometry::size;
use std::time::Duration;

#[component]
fn Card() -> impl IntoElement {
    fixture(FrostTheme::Paper, Locale::ZhCn)
}

#[component]
fn EnglishCard() -> impl IntoElement {
    fixture(FrostTheme::Obsidian, Locale::En)
}

fn fixture(palette: FrostTheme, language: Locale) -> impl IntoElement {
    let bridge = RuntimeBridge::new_isolated();
    let row = Pending {
        title: "local.file.edit".into(),
        id: "synthetic".into(),
        actions: vec!["allow_once".into(), "deny".into()],
        review: serde_json::json!({"tool":"acp_review_access","arguments":{
            "type":"acpCommand","command":"ls -la && cat README.md","cwd":"/project/demo"
        }})
        .to_string(),
        ..Default::default()
    };
    let mut snap = RuntimeSnapshot::default();
    snap.conversations.entry("w".into()).or_default().pending = Arc::new(vec![row.clone()]);
    snap.connected = true;
    bridge.update_snapshot(|s| *s = snap.clone());
    let worker = std::cell::RefCell::new(bridge.test_worker());
    let fields = RuntimeFields::new(&snap);
    provide_context(fields);
    let strings = UiStrings::for_locale(language);
    let theme = signal(palette);
    let last = signal(String::new());
    view()
        .w_full()
        .flex_col()
        .child(approval_card(theme, strings, &bridge, "w", &row))
        .child(
            PeerButton::secondary(theme, "Test sync")
                .on_press(move || {
                    let mut inbox = worker.borrow_mut();
                    let mut action = "none".to_string();
                    if let Ok(AppCommand::ResolveApproval { action: a, .. }) = inbox.try_recv() {
                        action = a;
                    }
                    assert!(inbox.try_recv().is_err(), "duplicate decision");
                    last.set(format!("decision {action}"));
                    fields.live.set(bridge.snapshot());
                })
                .build(),
        )
        .child(text(move || last.get()))
}

#[test]
fn r46_approval_buttons_center_labels_and_share_the_footer() {
    for width in [554., 280., 195., 165.] {
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Card>());
        cfg.viewport = size(px(width), px(440.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.wait_for("仅本次允许").unwrap();
        app.wait_for("运行命令").unwrap();
        let nodes = app.screen().layout_nodes();
        let label = |name: &str| {
            nodes
                .iter()
                .find(|n| !n.hidden && n.text.as_ref().is_some_and(|t| t.text.text == name))
                .unwrap()
        };
        let button = |name: &str| {
            nodes
                .iter()
                .find(|n| n.id == label(name).parent)
                .unwrap()
                .bounds
        };
        for title in ["仅本次允许", "拒绝"] {
            let a = label(title).bounds;
            let b = button(title);
            assert!(
                (a.center().x.0 - b.center().x.0).abs() <= 0.6,
                "{title}: {a:?} in {b:?}"
            );
            assert!(b.origin.x.0 >= 0. && b.origin.x.0 + b.size.width.0 <= width);
        }
        let more = button("查看技术详情");
        let allow = button("仅本次允许");
        println!(
            "{width}pt: more={more:?} allow={allow:?} deny={:?}",
            button("拒绝")
        );
        assert!(more.origin.x.0 < 24.);
        let deny = button("拒绝");
        assert!((deny.origin.x.0 + deny.size.width.0 - (width - 12.)).abs() <= 1.);
        assert!(deny.origin.x.0 >= allow.origin.x.0 + allow.size.width.0 + 5.);
        if more.size.width.0 + allow.size.width.0 + deny.size.width.0 + 14. <= width - 24. {
            assert!(allow.origin.x.0 >= more.origin.x.0 + more.size.width.0 + 7.);
            assert!((more.center().y.0 - allow.center().y.0).abs() < 1.);
        } else {
            assert!(more.origin.y.0 + more.size.height.0 <= allow.origin.y.0);
        }
        app.press("查看技术详情").unwrap();
        app.wait(Duration::from_millis(350)).unwrap();
        app.press("收起技术详情").unwrap();
        app.wait_for("查看技术详情").unwrap();
    }
}

#[test]
fn r46_dark_approval_only_chosen_action_spins_without_shifting() {
    for (chosen, other, key) in [
        ("Allow once", "Deny", "allow_once"),
        ("Deny", "Allow once", "deny"),
    ] {
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<EnglishCard>());
        cfg.viewport = size(px(280.), px(620.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.wait_for("Run a command").unwrap();
        app.press("Technical details").unwrap();
        app.wait(Duration::from_millis(350)).unwrap();
        app.press("Hide technical details").unwrap();
        app.wait(Duration::from_millis(350)).unwrap();
        let rect = |app: &nsh_testing::Headless, name: &str| {
            let nodes = app.screen().layout_nodes();
            let label = nodes
                .iter()
                .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == name))
                .unwrap();
            nodes.iter().find(|n| n.id == label.parent).unwrap().bounds
        };
        let before = rect(&app, chosen);
        let adjacent = rect(&app, other);
        app.press(chosen).unwrap();
        app.wait(Duration::from_millis(50)).unwrap();
        app.press("Test sync").unwrap();
        app.wait_for(&format!("decision {key}")).unwrap();
        assert!(
            app.screen()
                .layout("id:button-busy-indicator")
                .unwrap()
                .is_none()
        );
        app.wait(Duration::from_millis(250)).unwrap();
        let spinner = app
            .screen()
            .layout("id:button-busy-indicator")
            .unwrap()
            .unwrap()
            .bounds;
        assert_eq!(before, rect(&app, chosen));
        assert_eq!(adjacent, rect(&app, other));
        assert!(
            before.contains(&spinner.center()),
            "spinner {spinner:?} button {before:?}"
        );
        assert_eq!(
            app.screen()
                .layout_nodes()
                .iter()
                .filter(|n| n.test_id.as_deref() == Some("button-busy-indicator"))
                .count(),
            1
        );
        let _ = app.press(other);
        let _ = app.press(chosen);
        app.press("Test sync").unwrap();
        app.wait_for("decision none").unwrap();
    }
}
