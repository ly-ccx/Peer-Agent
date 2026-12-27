//! Real editor and row callbacks over an isolated local queue. No RPC.
use super::*;
use crate::{
    state::{RuntimeBridge, drafts::Draft, worker_queue::QueueTargetKey},
    ui::i18n::Locale,
};
use std::sync::{Arc, Mutex};

static OWNER: Mutex<Option<(Arc<RuntimeBridge>, Draft)>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

#[component]
fn GuardDock() -> impl IntoElement {
    let (bridge, initial) = OWNER.lock().unwrap().take().unwrap();
    provide_context(bridge.clone());
    let key = bridge.drafts.lock().unwrap().bot("w", "r", Some("L".into()));
    provide_context(key.clone());
    let bound = crate::ui::drafts::bind(key, initial);
    bot_composer_view(ComposerViewProps {
        theme: signal(FrostTheme::Paper),
        strings: UiStrings::for_locale(Locale::En),
        workspace_id: "w".into(),
        conversation_id: "L".into(),
        bot_name: "Peer".into(),
        draft: bound.text,
        quote: bound.quote,
        attachments: bound.files,
        prediction_from_core: None,
        generating: signal(false),
        editor: element_ref(),
        narrow_three_pane: false,
        access_level: WorkspaceAccessLevel::FullAccess,
        git_overview: None,
        runtime_catalog: RuntimeCatalogState::default(),
        active_runtime: None,
        runtime_popover_open: signal(false),
        airspace: OverlayAirspaceCoordinator::new(),
        callbacks: ComposerCallbacks {
            on_send: Rc::new(|_, _, _| panic!("withdrawal submitted a message")),
            on_stop: Rc::new(|| panic!("withdrawal stopped a turn")),
            on_locate_quote: Rc::new(|_| {}),
            on_switch_runtime: Rc::new(|_, _| {}),
            on_set_access: Rc::new(|_| {}),
            on_set_git_base: Rc::new(|_, _| {}),
            on_request_prediction: Rc::new(|_| {}),
            on_cancel_prediction: Rc::new(|_| {}),
        },
    })
}

fn check_main(current: Draft, replace: bool) {
    check_editor(current, replace, false);
}

fn check_editor(current: Draft, replace: bool, compose: bool) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        let mut bot = crate::rpc::BotListItem {
            workspace_id: "w".into(),
            logical_conversation_id: "L".into(),
            ..Default::default()
        };
        bot.profile.registration_id = Some("r".into());
        s.bots.push(bot);
        s.access_policies.insert("w".into(), WorkspaceAccessLevel::FullAccess);
        s.access_revisions.insert("w".into(), 1);
    });
    let target = QueueTargetKey::main_chat("w", "L");
    b.seed_unsent_draft(&target, "L", "  original  ", vec![]);
    *OWNER.lock().unwrap() = Some((b.clone(), current.clone()));
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<GuardDock>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1100.), px(650.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:queued-row-0-edit").unwrap();
    let key = b.drafts.lock().unwrap().bot("w", "r", Some("L".into()));
    let read = || b.drafts.lock().unwrap().read(&key).unwrap_or_default();
    assert_eq!(read(), current);
    assert!(!app.shows("id:queue-draft-blocked"));
    if compose {
        app.compose("id:message-editor", "组字").unwrap();
        assert_eq!(read(), current);
    }
    // No WorkerQueueTick subscription: hold the old closure over a replacement.
    if replace {
        let old = b.worker_queues.pop_next_fifo(&target).unwrap();
        b.seed_unsent_draft(&target, "L", "replacement", vec![]);
        let next = &b.worker_queues.get(&target).items[0];
        assert_eq!(old.queue_id, next.queue_id);
        assert_ne!(old.full_text, next.full_text);
        assert!(app.shows("original"));
    }
    let before = b.worker_queues.get(&target);
    app.press("id:queued-row-0-edit").unwrap();
    if compose || replace || current != Draft::default() {
        app.wait_for("id:queue-draft-blocked").unwrap();
        assert_eq!(read(), current);
        assert_eq!(b.worker_queues.get(&target), before);
        assert_eq!(app.screen().input_text("id:message-editor").unwrap(), Some(current.text.as_str()));
    } else {
        assert_eq!(read(), Draft { text: "  original  ".into(), ..Default::default() });
        assert!(b.worker_queues.get(&target).items.is_empty());
        assert_eq!(app.screen().input_text("id:message-editor").unwrap(), Some("  original  "));
    }
}

#[test]
fn guard744_main_text() {
    check_main(Draft::default(), false);
}

#[test]
fn guard744_main_composition() {
    check_editor(Draft::default(), false, true);
}

#[test]
fn guard744_main_stale_closure() {
    check_main(Draft::default(), true);
}

#[test]
fn guard744_main_whitespace() {
    check_main(Draft { text: " ".into(), ..Default::default() }, false);
}

#[test]
fn guard744_main_quote() {
    check_main(Draft {
        quote: Some(QuoteReference { message_id: "q".into(), excerpt: "quote".into(), ..Default::default() }),
        ..Default::default()
    }, false);
}

#[test]
fn guard744_main_selected_file() {
    check_main(Draft {
        files: vec![ComposerAttachmentPayload {
            id: "selected".into(), name: "local.txt".into(), text: Some("only copy".into()),
            kind: crate::rpc::AttachmentKind::Text, ..Default::default()
        }],
        ..Default::default()
    }, false);
}
