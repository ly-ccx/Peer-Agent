use super::*;
use ratatui::{Terminal, backend::TestBackend};
use std::fmt::Write;

type State = CoordinationState<&'static str, &'static str>;

fn key(state: &mut State, key: KeyCode) -> CoordinationInput {
    state.handle_key(KeyEvent::new(key, KeyModifiers::NONE))
}

fn load(input: CoordinationInput) -> CoordinationRequest {
    let CoordinationInput::Load(request) = input else {
        panic!("key did not request a page");
    };
    request
}

fn respond(
    state: &mut State,
    request: &CoordinationRequest,
    items: &[(u64, &'static str)],
    high: u64,
    cursor: Option<&str>,
) {
    assert!(
        state.apply(
            request,
            CoordinationResponse {
                page: Some(Ok(CoordinationPage {
                    items: items
                        .iter()
                        .map(|(seq, text)| (seq.to_string(), *text))
                        .collect(),
                    high_watermark: high.to_string(),
                    next_cursor: cursor.map(str::to_owned),
                })),
                decision: Ok(None),
            },
        )
    );
}

fn render(state: &State) -> String {
    let view = state
        .view(
            |item| vec![(*item).into()],
            |decision, _| vec![(*decision).into()],
        )
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
    terminal
        .draw(|frame| {
            render_coordination(
                frame,
                frame.area(),
                &view,
                TuiLocale::EnUs,
                &crate::DARK_PALETTE,
            );
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let mut output = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            write!(output, "{}", buffer[(x, y)].symbol()).unwrap();
        }
        output.push('\n');
    }
    output
}

#[test]
fn task_detail_starts_collapsed_and_background_decisions_do_not_load_the_log() {
    let mut state = State::default();
    let enter = state.select("workspace", "a").unwrap();
    assert_eq!(enter.load, CoordinationLoad::Decision);
    assert!(!state.is_expanded());
    let collapsed = render(&state);
    assert!(collapsed.contains("▸ Coordination Log  [F5]"));
    assert!(!collapsed.contains("No coordination records."));
    assert!(state.apply(
        &enter,
        CoordinationResponse {
            page: None,
            decision: Ok(None)
        }
    ));

    let background = state.refresh().unwrap();
    assert_eq!(background.load, CoordinationLoad::Decision);
    assert!(state.apply(
        &background,
        CoordinationResponse {
            page: None,
            decision: Ok(Some("Decision needed"))
        }
    ));
    assert!(!state.is_expanded());
    assert_eq!(state.items().count(), 0);
    assert!(render(&state).contains("Decision needed"));

    let latest = load(key(&mut state, KeyCode::F(5)));
    assert_eq!(latest.load, CoordinationLoad::Latest);
    assert!(latest.before_cursor.is_none());
    assert!(render(&state).contains("Loading coordination records"));
    respond(&mut state, &latest, &[], 0, None);
    assert!(render(&state).contains("No coordination records."));
    let background = state.refresh().unwrap();
    respond(&mut state, &background, &[(1, "first record")], 1, None);
    assert!(render(&state).contains("first record"));
    assert_eq!(key(&mut state, KeyCode::F(5)), CoordinationInput::Redraw);
    assert!(!state.is_expanded());
    assert!(!render(&state).contains("first record"));
}

#[test]
fn older_page_preserves_reading_focus_and_orders_full_width_ordinals() {
    let max = u64::MAX;
    let mut state = State::default();
    state.select("workspace", "a");
    let latest = load(key(&mut state, KeyCode::F(5)));
    respond(
        &mut state,
        &latest,
        &[(max, "newest"), (max - 1, "middle")],
        max,
        Some("older"),
    );
    assert!(render(&state).contains("[PgUp] Load older"));
    let before = state.focus;
    let background = state.refresh().unwrap();
    let older = load(key(&mut state, KeyCode::PageUp));
    assert_eq!(older.before_cursor.as_deref(), Some("older"));
    assert!(!state.apply(
        &background,
        CoordinationResponse {
            page: None,
            decision: Ok(None)
        }
    ));
    respond(
        &mut state,
        &older,
        &[(max - 2, "[Content erased]"), (9, "first")],
        max,
        None,
    );
    assert_eq!(
        state.items().copied().collect::<Vec<_>>(),
        ["first", "[Content erased]", "middle", "newest"]
    );
    assert_eq!(state.focus, before);
    assert_eq!(state.high_watermark(), Some("18446744073709551615"));
    assert!(!render(&state).contains("[Content erased]"));
    assert_eq!(key(&mut state, KeyCode::Up), CoordinationInput::Redraw);
    let screen = render(&state);
    assert!(screen.contains("[Content erased]"));
    assert!(screen.find("[Content erased]") < screen.find("middle"));
}

#[test]
fn latest_updates_keep_the_loaded_watermark_and_the_reading_position() {
    let mut state = State::default();
    state.select("workspace", "a");
    let latest = load(key(&mut state, KeyCode::F(5)));
    respond(
        &mut state,
        &latest,
        &[(2, "second"), (3, "third")],
        3,
        Some("snapshot"),
    );
    let refresh = state.refresh().unwrap();
    assert_eq!(refresh.scope_cursor.as_deref(), Some("snapshot"));
    respond(
        &mut state,
        &refresh,
        &[(3, "[Content unavailable]"), (4, "fourth")],
        4,
        Some("newer"),
    );
    assert_eq!(state.next_cursor(), Some("snapshot"));
    assert_eq!(state.focus, Some(2));
    assert_eq!(
        state.items().copied().collect::<Vec<_>>(),
        ["second", "[Content unavailable]"]
    );
    assert!(render(&state).contains("[r] Load latest"));
}

#[test]
fn switching_scope_and_reopening_drop_late_responses() {
    let mut state = State::default();
    state.select("workspace", "first");
    let first = load(key(&mut state, KeyCode::F(5)));
    let second = state.select("workspace", "second").unwrap();
    assert!(!state.apply(
        &first,
        CoordinationResponse {
            page: None,
            decision: Ok(Some("first's answer"))
        }
    ));
    assert!(state.apply(
        &second,
        CoordinationResponse {
            page: None,
            decision: Ok(Some("second's answer"))
        }
    ));
    let second_first_open = load(key(&mut state, KeyCode::F(5)));
    key(&mut state, KeyCode::F(5));
    let second_second_open = load(key(&mut state, KeyCode::F(5)));
    assert!(!state.apply(
        &second_first_open,
        CoordinationResponse {
            page: None,
            decision: Ok(None)
        }
    ));
    assert!(state.apply(
        &second_second_open,
        CoordinationResponse {
            page: None,
            decision: Ok(Some("second's answer"))
        }
    ));
    assert!(!render(&state).contains("first's answer"));
    assert!(render(&state).contains("second's answer"));
}

#[test]
fn invalid_cursor_clears_cached_content_and_retries_latest() {
    let mut state = State::default();
    state.select("workspace", "a");
    let latest = load(key(&mut state, KeyCode::F(5)));
    respond(
        &mut state,
        &latest,
        &[(2, "formerly visible")],
        2,
        Some("expired"),
    );
    let older = load(key(&mut state, KeyCode::PageUp));
    assert!(state.apply(
        &older,
        CoordinationResponse {
            page: Some(Err("coordination_cursor_invalid".into())),
            decision: Ok(None),
        }
    ));
    let error = render(&state);
    assert!(error.contains("Cursor expired."));
    assert!(error.contains("[r] Retry"));
    assert!(!error.contains("formerly visible"));
    let retry = load(key(&mut state, KeyCode::Char('r')));
    assert_eq!(retry.load, CoordinationLoad::Latest);
    assert!(retry.before_cursor.is_none());
    respond(&mut state, &retry, &[(2, "[Content erased]")], 2, None);
    assert!(render(&state).contains("[Content erased]"));
}
