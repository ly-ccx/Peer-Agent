use super::super::airspace::OVERLAY_SEARCH_MODAL;
use super::*;
#[test]
fn dismiss_reopen_stale_selection_and_single_dispatch() {
    #[component]
    fn Harness() -> impl IntoElement {
        let airspace = OverlayAirspaceCoordinator::new();
        airspace.set_open(OVERLAY_SEARCH_MODAL, true);
        let closed = signal(0);
        let first = Lease::acquire(airspace, "bot".into(), move || closed.set(1)).unwrap();
        let old = first.key.clone();
        assert_eq!(airspace.depth(), 2);
        assert!(Lease::acquire(airspace, "other".into(), || {}).is_none());
        drop(first);
        assert_eq!(closed.get_untracked(), 1);
        assert_eq!(airspace.depth(), 1);
        assert!(!claim(airspace, &old));
        let second = Lease::acquire(airspace, "bot".into(), || {}).unwrap();
        assert!(!claim(airspace, &old));
        assert!(claim(airspace, &second.key));
        assert!(!claim(airspace, &second.key));
        drop(second);
        assert!(airspace.is_slot_open(OVERLAY_SEARCH_MODAL));
        airspace.set_open(OVERLAY_SEARCH_MODAL, false);
        assert!(!airspace.is_active());
        view().child(text("native-menu-ok"))
    }
    let root = nsh_testing::windowed_root::<Harness>();
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).expect("start");
    app.wait_for("native-menu-ok").expect("lease harness");
}

#[test]
fn menu_button_picker_and_usage_filters_recolor_in_place_across_states_and_keep_native_menu() {
    use nsh_core::{Color, platform::ColorScheme};
    use std::time::{Duration, SystemTime};

    #[component]
    fn MenuThemeHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        effect(move || {
            theme.set(crate::ui::appearance::resolve(
                crate::rpc::SettingsAppearanceMode::System,
                dark(),
            ));
        });
        let airspace = OverlayAirspaceCoordinator::new();
        provide_context(airspace);
        let selected = signal(0usize);
        let picked = signal(0usize);
        let logs = signal(Vec::<&'static str>::new());
        let engine = signal(None::<String>);
        let direct_clicks = signal(0usize);
        view()
            .w(px(640.0))
            .h(px(420.0))
            .flex_col()
            .gap(px(10.0))
            .child(
                menu_button(theme, "DirectMenu".into(), move || {
                    vec![Some(Item::new("ActionA", move || {
                        direct_clicks.update(|n| *n += 1);
                    }))]
                })
                .test_id("nm-direct-menu"),
            )
            .child(picker(
                theme,
                selected,
                vec![(0usize, "Auto".into()), (1usize, "English".into())],
                Rc::new(move |idx| picked.set(idx)),
            ))
            .child(crate::ui::settings::usage_filters::sources(
                theme, true, logs,
            ))
            .child(crate::ui::settings::usage_filters::selection(
                theme,
                vec![
                    ("codex".into(), "Codex".into()),
                    ("peer".into(), "Peer Core".into()),
                ],
                engine,
                "全部引擎",
            ))
            .child(text(move || {
                format!(
                    "picked={};logs={};direct={};airspace={}",
                    picked.get(),
                    logs.with(|l| l.join(",")),
                    direct_clicks.get(),
                    airspace.is_active(),
                )
            }))
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<MenuThemeHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::geometry::size(px(640.0), px(420.0));
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = nsh_testing::Headless::start(cfg).expect("start");
    app.set_viewport(nsh_core::geometry::size(px(640.0), px(420.0)))
        .expect("viewport");
    app.wait_for("text:DirectMenu").expect("direct menu");

    let set_theme = |app: &mut nsh_testing::Headless, next: FrostTheme| {
        app.set_environment("system appearance", |env| {
            env.color_scheme = if next.is_dark() {
                ColorScheme::Dark
            } else {
                ColorScheme::Light
            };
        })
        .unwrap();
        app.wait(Duration::from_millis(200)).unwrap();
    };

    let fill = |app: &nsh_testing::Headless, sel: &str| {
        app.screen()
            .view_style(sel)
            .unwrap_or_else(|e| panic!("view_style({sel}): {e}"))
            .unwrap_or_else(|| panic!("missing view_style({sel})"))
            .background_color
    };
    let text_color = |app: &nsh_testing::Headless, sel: &str| {
        app.screen()
            .span_style(sel)
            .unwrap_or_else(|e| panic!("span_style({sel}): {e}"))
            .color
    };

    let direct_id = app.screen().id("id:nm-direct-menu").unwrap();
    let picker_id = app.screen().id("label:Auto").unwrap();
    let sources_id = app.screen().id("label:本机日志来源").unwrap();
    let engine_id = app.screen().id("label:全部引擎").unwrap();

    let assert_default_palette = |app: &nsh_testing::Headless, theme: FrostTheme| {
        let p = theme.palette();
        for (btn_sel, txt_sel) in [
            ("id:nm-direct-menu", "text:DirectMenu"),
            ("label:Auto", "text:Auto"),
            ("label:本机日志来源", "text:本机日志来源"),
            ("label:全部引擎", "text:全部引擎"),
        ] {
            assert_eq!(
                fill(app, btn_sel),
                Some(Color::from(p.control_fill).0),
                "{theme:?} {btn_sel} bg"
            );
            assert_eq!(
                text_color(app, txt_sel),
                Color::from(p.graphite_base),
                "{theme:?} {txt_sel} fg"
            );
        }
    };

    assert_default_palette(&app, FrostTheme::Paper);

    // Flip Paper -> Obsidian -> Paper: same NodeIds, reactive colors update in place.
    set_theme(&mut app, FrostTheme::Obsidian);
    assert_default_palette(&app, FrostTheme::Obsidian);
    assert_eq!(app.screen().id("id:nm-direct-menu").unwrap(), direct_id);
    assert_eq!(app.screen().id("label:Auto").unwrap(), picker_id);
    assert_eq!(app.screen().id("label:本机日志来源").unwrap(), sources_id);
    assert_eq!(app.screen().id("label:全部引擎").unwrap(), engine_id);

    set_theme(&mut app, FrostTheme::Paper);
    assert_default_palette(&app, FrostTheme::Paper);

    // Stationary hover on `menu_button` must follow theme flips WITHOUT pointer re-entry.
    app.hover("label:本机日志来源").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert_eq!(
        fill(&app, "label:本机日志来源"),
        Some(Color::from(FrostTheme::Paper.palette().control_hover).0)
    );
    set_theme(&mut app, FrostTheme::Obsidian);
    assert_eq!(
        fill(&app, "label:本机日志来源"),
        Some(Color::from(FrostTheme::Obsidian.palette().control_hover).0)
    );
    assert_eq!(app.screen().id("label:本机日志来源").unwrap(), sources_id);

    // Real native system popup menu still opens, checks/selects items, and releases airspace.
    app.press("label:本机日志来源").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    let entries = app.menu().expect("native popup menu should open");
    assert!(entries.iter().any(|e| e.label == "Codex"));
    assert!(entries.iter().any(|e| e.label == "Claude Code"));
    assert!(
        entries
            .iter()
            .any(|e| e.label == "本次查看时读取本机日志" && e.disabled)
    );
    app.choose_menu_item("Codex").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .texts()
            .contains(&"picked=0;logs=codex;direct=0;airspace=false"),
        "unexpected state after native menu pick: {:?}",
        app.screen().texts()
    );

    // Picker still opens native menu, updates selection, and keeps reactive Obsidian colors.
    app.press("label:Auto").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    let picker_entries = app.menu().expect("picker native menu should open");
    assert!(
        picker_entries
            .iter()
            .any(|e| e.label == "Auto" && e.checked == Some(true))
    );
    assert!(
        picker_entries
            .iter()
            .any(|e| e.label == "English" && e.checked == Some(false))
    );
    app.choose_menu_item("English").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(
        fill(&app, "label:English"),
        Some(Color::from(FrostTheme::Obsidian.palette().control_fill).0)
    );
    assert_eq!(
        text_color(&app, "text:English"),
        Color::from(FrostTheme::Obsidian.palette().graphite_base)
    );
    assert!(
        app.screen()
            .texts()
            .contains(&"picked=1;logs=codex;direct=0;airspace=false"),
        "unexpected state after picker selection: {:?}",
        app.screen().texts()
    );
}
