use super::*;
use nsh_core::geometry::size;
use std::time::Duration;

#[component]
fn Create() -> impl IntoElement {
    let chosen = signal(String::new());
    let callbacks = OnboardingCallbacks {
        on_close: Rc::new(|| {}),
        on_open_providers: Rc::new(|| {}),
        on_create_bot: Rc::new(move |_, _, avatar| {
            let BotAvatarModel::Generated { color, .. } = avatar else {
                panic!("unexpected upload")
            };
            chosen.set(format!("saved {color}"));
        }),
    };
    view()
        .w_full()
        .h_full()
        .child(text(move || chosen.get()))
        .child(bot_onboarding_modal_overlay(
            crate::ui::motion::Presence::modal(|| true),
            signal(FrostTheme::Paper),
            true,
            vec![],
            callbacks,
        ))
}

#[test]
fn r46_palette_modal_swatches_have_no_text_content() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Create>());
    cfg.viewport = size(px(1280.), px(860.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait_for("挑选猫猫形象").unwrap();
    app.wait(Duration::from_millis(350)).unwrap();
    for bg in CatBgTheme::ALL {
        let label = bg.label(true);
        assert!(
            !app.screen()
                .layout_nodes()
                .into_iter()
                .any(|n| !n.hidden && n.text.as_ref().is_some_and(|t| t.text.text == label)),
            "{label} is drawn as a caption on a tiny swatch"
        );
    }

    exercise_swatches(&mut app, true);
}

fn exercise_swatches(app: &mut nsh_testing::Headless, create: bool) {
    let mut rects = Vec::new();
    for (i, bg) in CatBgTheme::ALL.iter().enumerate() {
        let id = format!("cat-color-{i}");
        app.press(&format!("id:{id}")).unwrap();
        app.wait(Duration::from_millis(60)).unwrap();
        let screen = app.screen().layout_nodes();
        let find = |name: &str| {
            screen
                .iter()
                .find(|n| !n.hidden && n.test_id.as_deref() == Some(name))
                .unwrap()
                .bounds
        };
        let rect = find(&id);
        assert_eq!(rect.size, size(px(28.), px(28.)));
        assert!(rect.contains(&find("cat-color-selected").center()));
        rects.push(rect);
        if create {
            app.press("随机换一只").unwrap();
            app.press("创建并激活机器人").unwrap();
        }
        app.wait_for(&format!("saved {}", bg.color_key())).unwrap();
    }
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            assert!(
                (a.origin.x.0 - b.origin.x.0).abs() >= 28.
                    || (a.origin.y.0 - b.origin.y.0).abs() >= 28.
            );
        }
    }
    if !create {
        assert!(rects.last().unwrap().origin.y > rects[0].origin.y);
    }
}

#[component]
fn Workshop() -> impl IntoElement {
    let changed = signal(String::new());
    let spec = signal(BotAvatarSpec::global_peer());
    view()
        .w(px(275.))
        .flex_col()
        .child(text(move || changed.get()))
        .child(crate::ui::bot_settings::cat_avatar_workshop_view(
            signal(FrostTheme::Obsidian),
            false,
            spec,
            signal(None),
            None,
            None,
            Rc::new(move |s| changed.set(format!("saved {}", s.theme.color_key()))),
            Rc::new(|_| {}),
        ))
}
#[test]
fn r46_palette_edit_wraps_and_updates_the_same_selection() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Workshop>());
    cfg.viewport = size(px(350.), px(1000.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.wait_for("Theme backdrop").unwrap();
    exercise_swatches(&mut app, false);
}
