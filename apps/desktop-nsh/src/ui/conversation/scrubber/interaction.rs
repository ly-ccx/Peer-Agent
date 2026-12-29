use super::super::{
    cards::CardCallbacks,
    message_list::{DockHeight, virtualized_message_list},
    reply_bubble::MessageRowCallbacks,
};
use super::*;
use nsh_core::{
    element::on_host_event,
    geometry::{point, size},
};
use nsh_testing::{Headless, LayoutNode};
use serde_json::json;

fn rows(start: i32) -> History<ConversationMessage> {
    (start..=15)
        .flat_map(|i| {
            [
                ConversationMessage {
                    id: format!("u-{i}"),
                    input_id: Some(format!("input-{i}")),
                    role: ConversationRole::User,
                    content: format!("Question {i:02}"),
                    ..Default::default()
                },
                ConversationMessage {
                    id: format!("a-{i}"),
                    role: ConversationRole::Assistant,
                    content: format!("Answer {i} {}", "text ".repeat(20 * (i as usize % 5))),
                    ..Default::default()
                },
            ]
        })
        .collect()
}

#[component]
fn ScrubberHarness() -> impl IntoElement {
    let theme = signal(FrostTheme::Paper);
    let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
    let messages = signal(rows(1));
    let list_ref = nsh_core::element::element_ref();
    let highlighted = signal(None::<String>);
    let editor = nsh_core::element::element_ref();
    let search = ChatSearch::new(
        editor,
        crate::ui::airspace::OverlayAirspaceCoordinator::new(),
    );
    let lens_state = ScrubberLensState::new();
    provide_context(lens_state);
    provide_context(ScrubberVisible(computed(move || {
        messages.with(has_scrubber_turns)
    })));
    let dock = signal(100.);
    provide_context(DockHeight(dock));
    viewport::Viewport::install(list_ref);
    let scope = signal("one".to_owned());
    provide_context(ConversationScope(scope));
    on_host_event("change", move |v| match v.as_str().unwrap() {
        "switch" => scope.set("two".to_owned()),
        "three" => messages.set(rows(13)),
        "four" => messages.set(rows(12)),
        "dock" => dock.set(285.),
        "prepend" => messages.set(rows(-1)),
        "replace" => messages.update(|h| {
            h[14].id = "server-8".into();
            h[14].content = "[Image #1] Revised".into();
        }),
        "stream" => messages.update(|h| {
            let i = h.len() - 1;
            h[i].streaming = true;
            h[i].content.push_str(&"tail ".repeat(400));
        }),
        "long" => messages.update(|h| h[15].content.push_str(&"long ".repeat(2500))),
        "top" => list_ref.scroll_to_offset(px(0.), false),
        "end" => list_ref.scroll_to_end(false),
        "middle" => list_ref.scroll_to_index(14, percentage(0.), px(270.), false),
        "answer" => list_ref.scroll_to_index(15, percentage(0.), px(0.), false),
        _ => unreachable!(),
    });
    let callbacks = MessageRowCallbacks {
        on_retry_delivery: Rc::new(|| {}),
        on_check_status: Rc::new(|| {}),
        on_retry_input: Rc::new(|_| {}),
        on_quote: Rc::new(|_| {}),
        on_jump_message: Rc::new(|_| {}),
        on_open_link: Rc::new(|_| {}),
        on_expand_canvas: None,
        cards: CardCallbacks {
            on_open_matter: Rc::new(|_| {}),
            on_answer_decision: Rc::new(|_, _, _, _, _, _| {}),
            on_decide_approval: Rc::new(|_, _, _| {}),
            on_act_handoff: Rc::new(|_, _| {}),
            on_retry_turn: Rc::new(|_| {}),
        },
    };
    let xy = signal((0., 0.));
    on_host_event("probe", move |v| {
        xy.set(serde_json::from_value(v.clone()).unwrap())
    });
    view()
        .w_full()
        .h_full()
        .relative()
        .flex_col()
        .on_mouse_up(move |_: &nsh_core::MouseEvent| lens_state.mouse_up())
        .child(virtualized_message_list(
            theme,
            "test".into(),
            strings,
            "Bot".into(),
            messages,
            signal(false),
            computed(|| false),
            computed(|| (None, None)),
            signal(false),
            signal(None),
            highlighted,
            list_ref,
            crate::ui::airspace::OverlayAirspaceCoordinator::new(),
            Rc::new(|| {}),
            Rc::new(|| {}),
            callbacks,
        ))
        .child(scrubber_overlay(
            theme,
            strings,
            messages,
            list_ref,
            highlighted,
            search,
        ))
        .child(
            text(move || format!("jump:{:?}", highlighted.get()))
                .absolute()
                .top_0(),
        )
        .child(
            input()
                .element_ref(&editor)
                .test_id("test-editor")
                .absolute()
                .bottom(px(0.))
                .w(px(260.))
                .h(px(32.)),
        )
        .child(
            input()
                .test_id("other-input")
                .absolute()
                .bottom(px(0.))
                .left(px(300.))
                .w(px(180.))
                .h(px(32.)),
        )
        // A sibling with no pointer events makes Headless::hover run the window hit test
        // at its center. It cannot select an ancestor of the actual rail by name.
        .child(
            view()
                .test_id("probe")
                .pointer_events(PointerEvents::None)
                .absolute()
                .w(px(2.))
                .h(px(2.))
                .left(move || px(xy.get().0 - 1.))
                .top(move || px(xy.get().1 - 1.)),
        )
}
fn app() -> Headless {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ScrubberHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.os_version = (26, 0);
    cfg.viewport = size(px(1100.), px(820.));
    cfg.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(cfg).unwrap();
    app.set_viewport(size(px(1100.), px(820.))).unwrap();
    app.wait_for("id:conversation-list").unwrap();
    assert!(node(&app, "scrubber-rail-pill").bounds.size.height.0 < 820. * 0.65);
    app
}
fn node(app: &Headless, id: &str) -> LayoutNode {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| !n.hidden && n.test_id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("missing {id}"))
}
fn hover(app: &mut Headless, x: f32, y: f32) {
    let (x, y) = (x.round(), y.round());
    app.send_host_event("probe", json!([x, y])).unwrap();
    assert_eq!(node(app, "probe").bounds.center(), point(px(x), px(y)));
    app.hover("id:probe").unwrap();
}
fn tick(app: &mut Headless, i: usize, dy: f32) {
    let rail = node(app, "scrubber-rail-pill").bounds;
    let mut ticks = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| {
            n.bounds.size == size(px(26.), px(11.)) && n.bounds.center().x == rail.center().x
        })
        .collect::<Vec<_>>();
    ticks.sort_by(|a, b| a.bounds.origin.y.0.total_cmp(&b.bounds.origin.y.0));
    assert_eq!(ticks.len(), 15);
    let center = ticks[i - 1].bounds.center();
    hover(app, center.x.0, center.y.0 + dy);
}
fn wait(app: &mut Headless, ms: u64) {
    app.wait(Duration::from_millis(ms)).unwrap();
}
#[track_caller]
fn lens(app: &Headless, start: Option<usize>) {
    assert_eq!(
        app.screen().matches("id:scrubber-lens-popover").unwrap(),
        start.is_some()
    );
    assert_eq!(
        app.screen()
            .matches("id:scrubber-outside-backdrop")
            .unwrap(),
        start.is_some()
    );
    let nodes = app.screen().layout_nodes();
    let card = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("scrubber-lens-popover") && !n.hidden);
    assert_eq!(card.is_some(), start.is_some());
    let mut visible = nodes
        .iter()
        .filter(|n| {
            !n.hidden
                && n.text.is_some()
                && card.is_some_and(|c| {
                    let mut parent = n.parent;
                    while let Some(ancestor) = nodes.iter().find(|other| other.id == parent) {
                        if ancestor.id == c.id {
                            return c.bounds.contains(&n.bounds.center());
                        }
                        if ancestor.parent == parent {
                            break;
                        }
                        parent = ancestor.parent;
                    }
                    false
                })
        })
        .filter_map(|n| Some((n.bounds.origin.y.0, n.text.as_ref()?.text.text.as_str())))
        .filter(|(_, s)| s.starts_with("Question "))
        .collect::<Vec<_>>();
    visible.sort_by(|a, b| a.0.total_cmp(&b.0));
    let expected = start
        .map(|s| {
            (s..s + 7)
                .map(|i| format!("Question {i:02}"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert_eq!(
        visible.iter().map(|(_, s)| *s).collect::<Vec<_>>(),
        expected
    );
}
#[test]
fn first_entry_at_tick_or_gap() {
    for (i, dy, start) in [(15, 0., 9), (1, 0., 1), (8, 0., 5), (8, 4., 5)] {
        let mut a = app();
        tick(&mut a, i, dy);
        wait(&mut a, 50);
        lens(&a, None);
        wait(&mut a, 110);
        lens(&a, Some(start));
    }
}
#[test]
fn preview_fills_both_edges() {
    assert_eq!(
        lens_window(15, 14)
            .iter()
            .map(|(i, _)| i + 1)
            .collect::<Vec<_>>(),
        (9..=15).collect::<Vec<_>>()
    );
    assert_eq!(lens_window(15, 0).len(), 7);
}
fn digit(app: &mut Headless, upper: bool) {
    let rail = node(app, "scrubber-rail-pill").bounds;
    let mut labels = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.text.is_some() && rail.contains(&n.bounds.center()))
        .collect::<Vec<_>>();
    labels.sort_by(|a, b| a.bounds.origin.y.0.total_cmp(&b.bounds.origin.y.0));
    assert_eq!(labels.len(), 2);
    let center = labels[usize::from(!upper)].bounds.center();
    hover(app, center.x.0, center.y.0);
}
#[test]
fn dwell_survives_changing_ticks_and_digit_entry() {
    for upper in [true, false] {
        for delay in [50, 210] {
            let mut a = app();
            digit(&mut a, upper);
            wait(&mut a, delay);
            lens(&a, (delay > 140).then_some(9));
            tick(&mut a, 1, 0.);
            wait(&mut a, 40);
            tick(&mut a, 8, 0.);
            wait(&mut a, 70);
            lens(&a, Some(5));
        }
    }
}
#[test]
fn empty_column_sweep_reentry_and_dismissal() {
    let mut a = app();
    for y in [80., 770.] {
        hover(&mut a, 1075., y);
        wait(&mut a, 260);
        lens(&a, None);
    }
    tick(&mut a, 8, 0.);
    wait(&mut a, 50);
    lens(&a, None);
    hover(&mut a, 400., 120.);
    wait(&mut a, 200);
    lens(&a, None);
    for esc in [false, true] {
        tick(&mut a, 8, 0.);
        wait(&mut a, 180);
        lens(&a, Some(5));
        if esc {
            a.press_key("Escape").unwrap();
        } else {
            a.press_at("id:scrubber-outside-backdrop", point(px(120.), px(200.)))
                .unwrap();
        }
        lens(&a, None);
        hover(&mut a, 400., 120.);
    }
}

fn current(a: &Headless) -> usize {
    node(a, "scrubber-current")
        .text
        .unwrap()
        .text
        .text
        .parse()
        .unwrap()
}

#[test]
fn bridge_to_preview_and_jump_by_identity() {
    let mut a = app();
    tick(&mut a, 8, 0.);
    wait(&mut a, 180);
    lens(&a, Some(5));
    let row = node(&a, "scrubber-row-9").bounds.center();
    hover(&mut a, 1054., row.y.0);
    wait(&mut a, 50);
    hover(&mut a, row.x.0, row.y.0);
    wait(&mut a, 160);
    lens(&a, Some(5));
    a.send_host_event("change", json!("replace")).unwrap();
    assert!(a.shows("Revised"));
    a.press("id:scrubber-row-8").unwrap();
    assert!(a.shows("jump:Some(\"server-8\")"));
    lens(&a, None);
    tick(&mut a, 8, 0.);
    wait(&mut a, 180);
    a.send_host_event("change", json!("prepend")).unwrap();
    assert_eq!(current(&a), 10);
    lens(&a, Some(5));
    a.press("id:scrubber-row-10").unwrap();
    lens(&a, None);
    assert!(a.shows("jump:Some(\"u-8\")"));
}

#[test]
fn scrolling_and_resize_follow_the_list() {
    let mut a = app();
    let list = node(&a, "conversation-list").id;
    assert_eq!(current(&a), 15);
    a.scroll("id:conversation-list", px(-650.)).unwrap();
    assert!(current(&a) < 15);
    // The native list preserves its anchor as previously unseen rows are
    // measured. Request the exact boundary after the manual scroll.
    a.send_host_event("change", json!("top")).unwrap();
    assert_eq!(current(&a), 1);
    a.send_host_event("change", json!("middle")).unwrap();
    assert_eq!(current(&a), 8);
    a.send_host_event("change", json!("stream")).unwrap();
    assert_eq!(current(&a), 8);
    a.send_host_event("change", json!("prepend")).unwrap();
    assert_eq!(current(&a), 10);
    a.set_viewport(size(px(1100.), px(690.))).unwrap();
    assert_eq!(current(&a), 10);
    a.send_host_event("change", json!("dock")).unwrap();
    assert_eq!(current(&a), 9);
    a.send_host_event("change", json!("end")).unwrap();
    assert_eq!(current(&a), 17);
    assert_eq!(node(&a, "conversation-list").id, list);
}
#[test]
fn long_answer_and_cancelled_hover() {
    let mut a = app();
    a.send_host_event("change", json!("long")).unwrap();
    a.send_host_event("change", json!("answer")).unwrap();
    a.scroll("id:conversation-list", px(520.)).unwrap();
    assert_eq!(current(&a), 8);
    tick(&mut a, 1, 0.);
    wait(&mut a, 50);
    a.send_host_event("change", json!("switch")).unwrap();
    wait(&mut a, 150);
    lens(&a, None);
    assert_eq!(current(&a), 8);
}
#[test]
fn drag_off_rail_release_and_cancel() {
    use nsh_testing::{TouchAction as Action, TouchPointer};
    for end in [Action::Up, Action::Cancel] {
        let mut a = app();
        let target = "id:scrubber-tick-8";
        a.touch(&[TouchPointer::new(
            1,
            vec![
                Action::Down {
                    target: target.to_string(),
                    position: Some(point(px(13.), px(5.))),
                },
                Action::Move {
                    position: point(px(-38.), px(5. + 4. * 11.)),
                },
            ],
        )])
        .unwrap();
        lens(&a, Some(9));
        assert_eq!(current(&a), 12);
        assert!(a.shows("jump:Some(\"u-12\")"));
        a.touch(&[TouchPointer::new(1, vec![end])]).unwrap();
        lens(&a, None);
        wait(&mut a, 180);
        lens(&a, None);
    }
}

#[test]
fn search_is_independent_of_preview() {
    let mut a = app();
    a.press("id:scrubber-search-button").unwrap();
    a.type_text("id:scrubber-search-input", "Question 08")
        .unwrap();
    wait(&mut a, 400);
    assert!(a.shows("jump:Some(\"u-8\")"));
    assert!(a.shows("1 / 1"));
    tick(&mut a, 1, 0.);
    wait(&mut a, 160);
    lens(&a, Some(1));
    hover(&mut a, 400., 80.);
    wait(&mut a, 140);
    lens(&a, None);
    assert_eq!(current(&a), 8);
    assert!(a.shows("1 / 1"));
}

#[test]
fn escape_during_dwell_and_closing_grace() {
    let mut a = app();
    tick(&mut a, 8, 0.);
    wait(&mut a, 40);
    a.press_key("Escape").unwrap();
    wait(&mut a, 200);
    lens(&a, None);
    hover(&mut a, 400., 100.);
    tick(&mut a, 1, 0.);
    wait(&mut a, 180);
    lens(&a, Some(1));
    hover(&mut a, 400., 100.);
    wait(&mut a, 60);
    lens(&a, Some(1));
    wait(&mut a, 80);
    lens(&a, None);
    assert_eq!(current(&a), 15);
}

#[test]
fn rail_appears_only_when_the_fourth_prompt_is_in_history() {
    let mut a = app();
    a.send_host_event("change", json!("three")).unwrap();
    assert!(!a.screen().matches("id:scrubber-rail-pill").unwrap());
    a.send_host_event("change", json!("four")).unwrap();
    assert!(a.screen().matches("id:scrubber-rail-pill").unwrap());
    assert!(a.screen().matches("id:scrubber-tick-4").unwrap());
    assert!(!a.screen().matches("id:scrubber-tick-5").unwrap());
    a.hover("id:scrubber-tick-2").unwrap();
    wait(&mut a, 180);
    assert!(a.screen().matches("id:scrubber-row-4").unwrap());
    a.send_host_event("change", json!("three")).unwrap();
    lens(&a, None);
    assert!(!a.screen().matches("id:scrubber-rail-pill").unwrap());
}

#[test]
fn short_chat_find_uses_the_focused_editor_and_returns_the_draft() {
    let mut a = app();
    a.send_host_event("change", json!("three")).unwrap();
    a.type_text("id:other-input", "outside").unwrap();
    a.press_key("mod+f").unwrap();
    assert!(!a.screen().matches("id:scrubber-search-input").unwrap());
    a.type_text("id:test-editor", "draft").unwrap();
    a.compose("id:test-editor", "ni").unwrap();
    a.press_key("mod+f").unwrap();
    assert!(!a.screen().matches("id:scrubber-search-input").unwrap());
    a.compose("id:test-editor", "").unwrap();
    a.press_key("mod+f").unwrap();
    assert!(a.screen().matches("id:scrubber-search-input").unwrap());
    a.press_char("Q").unwrap();
    assert!(a.shows("1 / 3"));
    a.press_key("Escape").unwrap();
    assert!(!a.screen().matches("id:scrubber-search-input").unwrap());
    a.press_char("!").unwrap();
    assert_eq!(
        a.screen().input_text("id:test-editor").unwrap(),
        Some("draft!")
    );
}

#[test]
fn rail_search_steps_only_while_the_search_field_owns_the_keyboard() {
    let mut a = app();
    let find = "id:scrubber-search-input";
    a.press("id:scrubber-search-button").unwrap();
    a.type_text(find, "Question").unwrap();
    assert!(a.shows("1 / 15"));
    a.press_key("Enter").unwrap();
    assert!(a.shows("2 / 15"));
    a.press_key("shift+enter").unwrap();
    assert!(a.shows("1 / 15"));
    a.press_key("shift+enter").unwrap();
    assert!(a.shows("15 / 15"));
    // IME Enter must commit the candidate, never navigate to the first hit.
    a.compose(find, "是").unwrap();
    a.press_key("Enter").unwrap();
    assert_eq!(a.screen().input_text(find).unwrap(), Some("Question是"));
    assert!(a.shows("0 / 0"));
    a.type_text("id:other-input", "other").unwrap();
    a.press_key("Escape").unwrap();
    assert!(a.screen().matches(find).unwrap());
    a.type_text(find, "").unwrap();
    a.press_key("Escape").unwrap();
    assert!(!a.screen().matches(find).unwrap());
}
