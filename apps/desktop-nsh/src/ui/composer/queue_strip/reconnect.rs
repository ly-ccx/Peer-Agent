use super::*;
use crate::{
    rpc::{BotListItem, WorkspaceAccessLevel},
    state::RuntimeSnapshot,
};
use std::time::Duration;

#[cfg(test)]
#[component]
fn ReconnectingWorker() -> impl IntoElement {
    let mut initial = RuntimeSnapshot::default();
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "L".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("r".into());
    initial.bots.push(bot);
    initial.connected = true;
    let live = signal(initial);
    let reads = signal(0u32);
    watch_worker_source(live, "w".into(), move || reads.update(|r| *r += 1));
    view()
        .child(text(move || format!("reads {}", reads.get())))
        .child(text("access").on_press(move || {
            live.update(|s| {
                s.access_policies
                    .insert("w".into(), WorkspaceAccessLevel::FullAccess);
                s.access_revisions.insert("w".into(), 7);
            })
        }))
        .child(text("revoke").on_press(move || {
            live.update(|s| {
                s.access_revisions.clear();
            })
        }))
        .child(text("tick").on_press(move || live.update(|s| s.revision += 1)))
        .child(text("offline").on_press(move || live.update(|s| s.connected = false)))
        .child(text("online").on_press(move || {
            live.update(|s| {
                s.generation += 1;
                s.connected = true;
            })
        }))
}

#[test]
fn mounted_worker_reads_once_per_valid_source_after_reconnect_and_access_change() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ReconnectingWorker>());
    cfg.viewport = nsh_core::geometry::Size::new(px(420.), px(550.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("reads 0").unwrap();
    for (action, count) in [
        ("tick", 0),
        ("access", 1),
        ("tick", 1),
        ("offline", 1),
        ("online", 2),
        ("revoke", 2),
        ("access", 3),
        ("access", 3),
    ] {
        app.press(action).unwrap();
        app.wait(Duration::from_millis(40)).unwrap();
        assert!(
            app.shows(&format!("reads {count}")),
            "{action}: {:?}",
            app.screen().texts()
        );
    }
}
