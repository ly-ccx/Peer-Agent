use super::*;
use std::time::{Duration, SystemTime};

#[component]
fn TimerHost() -> impl IntoElement {
    let mut snap = RuntimeSnapshot {
        connected: true,
        ..Default::default()
    };
    let worker = peer_contract::common::ActiveWorkerRow {
        run_id: "run-1".into(),
        session_id: "same-thread".into(),
        started_at: Some("1970-01-01T00:00:01.000Z".into()),
        elapsed_sec: 41,
        status: "running".into(),
        ..Default::default()
    };
    let route = active_worker_route_key("scope", &worker);
    snap.bots.push(BotListItem {
        workspace_id: "scope".into(),
        active_workers: vec![worker],
        ..Default::default()
    });
    let fields = RuntimeFields::new(&snap);
    let elapsed = fields.worker_elapsed(&route, 0);
    view().child(text(move || elapsed.get()))
}

#[test]
fn r46_recheck_seconds_without_a_snapshot() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<TimerHost>());
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_secs(42));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.pause_clock().unwrap();
    app.first_render().unwrap();
    for expected in ["41s", "42s", "43s", "44s"] {
        assert!(
            app.shows(expected),
            "missing {expected}: {:?}",
            app.screen().texts()
        );
        app.fast_forward(Duration::from_secs(1)).unwrap();
    }
}

#[test]
fn r46_recheck_rolling_seconds() {
    for (s, label) in [
        (59, "59s"),
        (60, "1m00s"),
        (61, "1m01s"),
        (3599, "59m59s"),
        (3600, "1h00m00s"),
        (3601, "1h00m01s"),
    ] {
        assert_eq!(format_elapsed_sec(s), label);
    }
}

#[component]
fn ClockChanges() -> impl IntoElement {
    let mut snap = RuntimeSnapshot {
        connected: true,
        ..Default::default()
    };
    let mut worker = peer_contract::common::ActiveWorkerRow {
        run_id: "one".into(),
        session_id: "same".into(),
        status: "running".into(),
        started_at: Some("1970-01-01T00:00:01.000Z".into()),
        elapsed_sec: 58,
        ..Default::default()
    };
    let old = active_worker_route_key("w", &worker);
    snap.bots.push(BotListItem {
        workspace_id: "w".into(),
        active_workers: vec![worker.clone()],
        ..Default::default()
    });
    let fields = RuntimeFields::new(&snap);
    let frame = signal(snap.clone());
    let first = fields.worker_elapsed(&old, 0);
    worker.follow_up_epoch = 1;
    worker.run_id = "two".into();
    let next = fields.worker_elapsed(&active_worker_route_key("w", &worker), 0);
    let theme = signal(crate::ui::theme::FrostTheme::Paper);
    let mut v = view()
        .flex_col()
        .child(text(move || format!("old {}", first.get())))
        .child(text(move || format!("new {}", next.get())));
    for op in [
        "stale",
        "offline",
        "reconnect",
        "resume",
        "active",
        "finish",
    ] {
        let current = snap.clone();
        let successor = worker.clone();
        v = v.child(
            crate::ui::controls::PeerButton::secondary(theme, op)
                .on_press(move || {
                    let mut s = current.clone();
                    let w = &mut s.bots[0].active_workers[0];
                    match op {
                        "stale" => {
                            w.elapsed_sec = 0;
                        }
                        "offline" => s.connected = false,
                        "reconnect" => {}
                        "resume" | "active" | "finish" => {
                            *w = successor.clone();
                            w.started_at = None;
                            w.elapsed_sec = if op == "resume" { 14 } else { 2 };
                            w.status = match op {
                                "resume" => "queued",
                                "finish" => "completed",
                                _ => "running",
                            }
                            .into();
                        }
                        _ => unreachable!(),
                    }
                    fields.publish(frame, s);
                })
                .build(),
        );
    }
    v
}

#[test]
fn r46_clock_stays_monotonic_and_resets_only_for_the_new_run() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ClockChanges>());
    cfg.clock = nsh_engine::Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_secs(59));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.pause_clock().unwrap();
    app.first_render().unwrap();
    assert!(app.shows("old 58s"));
    app.fast_forward(Duration::from_secs(2)).unwrap();
    app.press("stale").unwrap();
    assert!(app.shows("old 1m00s"), "{:?}", app.screen().texts());
    app.press("offline").unwrap();
    app.fast_forward(Duration::from_secs(6)).unwrap();
    assert!(app.shows("old 1m00s"));
    app.press("reconnect").unwrap();
    assert!(app.shows("old 1m06s"));
    app.press("resume").unwrap();
    assert!(app.shows("new 14s"));
    app.press("active").unwrap();
    assert!(app.shows("new 2s"));
    app.fast_forward(Duration::from_secs(2)).unwrap();
    assert!(app.shows("new 4s"));
    app.press("finish").unwrap();
    app.fast_forward(Duration::from_secs(5)).unwrap();
    assert!(app.shows("new 4s") && app.shows("old 1m06s"));
}
