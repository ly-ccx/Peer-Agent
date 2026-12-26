//! Retain the actual controls while the host changes appearance. A cold mount
//! in each palette cannot detect a stale active thumb or interaction variant.
use super::*;
use nsh_core::{Color, platform::ColorScheme};
use nsh_testing::Headless;
use std::time::{Duration, SystemTime};

#[component]
fn ThemeControls() -> impl IntoElement {
    let theme = signal(FrostTheme::Paper);
    effect(move || {
        theme.set(crate::ui::appearance::resolve(
            crate::rpc::SettingsAppearanceMode::System,
            dark(),
        ));
    });
    let selected = signal(1usize);
    let checked = signal(true);
    let calls = signal(0usize);
    let draft = signal(String::from("draft"));
    view()
        .flex_col()
        .w(px(440.))
        .child(segmented_control_on_change(
            theme,
            selected,
            vec![(0, "Profile".into()), (1, "Brain".into())],
            Rc::new(move |_| calls.update(|n| *n += 1)),
        ))
        .child(choice_strip(
            theme,
            selected,
            vec![(0, "First".into()), (1, "Second".into())],
        ))
        .child(
            frost_switch_on_change(
                theme,
                checked,
                "Allow",
                Rc::new(move |_| calls.update(|n| *n += 1)),
            )
            .test_id("switch"),
        )
        .child(frost_checkbox(theme, signal(false), "Notify"))
        .child(
            input()
                .test_id("draft")
                .w_full()
                .h(px(32.))
                .value(move || draft.get())
                .on_change(move |s: &str| draft.set(s.to_owned())),
        )
        .child(text(move || format!("commits={}", calls.get())))
}

fn mounted() -> Headless {
    mount_desktop(nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<
        ThemeControls,
    >()))
}

fn mount_desktop(mut cfg: nsh_engine::EngineConfig) -> Headless {
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(cfg).unwrap();
    app.wait_for("id:segment-active-thumb").unwrap();
    app
}

fn notify(app: &mut Headless, theme: FrostTheme) {
    app.set_environment("system appearance", |env| {
        env.color_scheme = if theme.is_dark() {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        };
    })
    .unwrap();
    app.wait(Duration::from_millis(250)).unwrap();
}

fn fill(app: &Headless, selector: &str) -> Option<u32> {
    app.screen()
        .view_style(selector)
        .unwrap()
        .unwrap()
        .background_color
}

fn assert_selected(app: &Headless, theme: FrostTheme, label: &str) {
    let screen = app.screen();
    let p = theme.palette();
    let thumb = screen
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("segment-active-thumb") && !n.hidden)
        .unwrap();
    assert_eq!(Some(thumb.parent), screen.press_target(label).unwrap());
    assert!(screen.accessibility_state(label).unwrap().selected);
    assert_eq!(
        screen.span_style(label).unwrap().color,
        Color::from(p.segment_active_fg)
    );
    assert_eq!(
        fill(app, "id:segment-active-thumb"),
        Some(Color::from(p.segment_active_bg).0)
    );
}

#[test]
fn system_change_keeps_selection_focus_draft_and_node_identity() {
    let mut app = mounted();
    let nodes = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .map(|node| (node.id, node.parent, node.bounds))
            .collect::<Vec<_>>()
    };
    let original = nodes(&app);
    app.press_key("Tab").unwrap();
    for t in [
        FrostTheme::Obsidian,
        FrostTheme::Paper,
        FrostTheme::Obsidian,
    ] {
        notify(&mut app, t);
        assert_selected(&app, t, "Brain");
        assert_eq!(nodes(&app), original);
        assert!(app.screen().accessibility_state("Allow").unwrap().selected);
        assert!(app.screen().texts().contains(&"commits=0"));
    }
    // Enter must still reach the original keyboard target.
    app.press_key("Enter").unwrap();
    app.wait(Duration::from_millis(250)).unwrap();
    assert_selected(&app, FrostTheme::Obsidian, "Profile");
    app.press("Brain").unwrap();
    app.type_text("id:draft", "preserved").unwrap();
    let before = app
        .screen()
        .input_text("id:draft")
        .unwrap()
        .unwrap()
        .to_owned();
    assert!(before.contains("preserved"));
    notify(&mut app, FrostTheme::Paper);
    assert_eq!(
        app.screen().input_text("id:draft").unwrap(),
        Some(before.as_str())
    );
    assert_selected(&app, FrostTheme::Paper, "Brain");
    assert!(app.screen().texts().contains(&"commits=2"));
}

#[test]
fn mounted_hover_tracks_palette_and_selection_without_pointer_reentry() {
    let mut app = mounted();
    let p = FrostTheme::Obsidian.palette();
    app.hover("Profile").unwrap();
    notify(&mut app, FrostTheme::Obsidian);
    assert_eq!(fill(&app, "Profile"), Some(Color::from(p.control_hover).0));
    app.press("Profile").unwrap();
    app.wait(Duration::from_millis(250)).unwrap();
    assert_eq!(fill(&app, "Profile"), None);
    app.hover("Brain").unwrap();
    assert_eq!(fill(&app, "Brain"), Some(Color::from(p.control_hover).0));
}

#[test]
fn choice_and_boolean_variants_follow_the_mounted_theme() {
    let mut app = mounted();
    notify(&mut app, FrostTheme::Obsidian);
    let hover = FrostTheme::Obsidian.palette().control_hover;
    for (label, color) in [
        ("First", hover),
        ("Allow", hover.opacity(0.55)),
        ("Notify", hover.opacity(0.55)),
    ] {
        app.hover(label).unwrap();
        app.wait(Duration::from_millis(250)).unwrap();
        assert_eq!(fill(&app, label), Some(Color::from(color).0), "{label}");
    }
    assert!(app.screen().texts().contains(&"commits=0"));
}

#[test]
fn switch_keeps_value_and_callbacks_across_theme_changes() {
    let mut app = mounted();
    for (checked, theme, calls) in [
        (false, FrostTheme::Obsidian, "commits=1"),
        (true, FrostTheme::Paper, "commits=2"),
    ] {
        app.press("id:switch").unwrap();
        notify(&mut app, theme);
        assert_eq!(
            app.screen().accessibility_state("Allow").unwrap().selected,
            checked
        );
        assert!(app.screen().texts().contains(&calls));
    }
}

// Drive a selection change independently of the pointer. This exercises the
// return from selected to unselected without sending a second hover event.
#[component]
fn StationaryControls() -> impl IntoElement {
    let selected = signal(1usize);
    effect(move || selected.set(if dark() { 0 } else { 1 }));
    segmented_control(
        signal(FrostTheme::Paper),
        selected,
        vec![(0, "Profile".into()), (1, "Brain".into())],
    )
}

#[test]
fn stationary_hover_survives_selection_round_trip() {
    let mut app = mount_desktop(nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<
        StationaryControls,
    >()));
    app.hover("Profile").unwrap();
    let hover = Some(Color::from(FrostTheme::Paper.palette().control_hover).0);
    assert_eq!(fill(&app, "Profile"), hover);
    notify(&mut app, FrostTheme::Obsidian);
    assert_selected(&app, FrostTheme::Paper, "Profile");
    assert_eq!(fill(&app, "Profile"), None);
    notify(&mut app, FrostTheme::Paper);
    assert_selected(&app, FrostTheme::Paper, "Brain");
    assert_eq!(fill(&app, "Profile"), hover);
}
