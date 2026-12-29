use super::*;
use crate::state::drafts::{Draft, Key};
use std::sync::Mutex;

static ROOT: Mutex<Option<(Arc<RuntimeBridge>, QueuedMessageItem)>> = Mutex::new(None);

// Exercise the actual tray controls without introducing a connection, grants
// or a synthetic RPC reply. Both rows deliberately have the same preview.
#[component]
fn Gestures() -> impl IntoElement {
    let theme = signal(FrostTheme::Paper);
    let draft = signal(String::new());
    let events = signal(Vec::<(Action, String, u64)>::new());
    let record = move |row: &QueuedMessageItem, action: Action| {
        events.update(|v| v.push((action, row.queue_id.clone(), row.version)));
    };
    let mut first = original("  第一条  ");
    first.queue_id = "first".into();
    let mut second = original("  第二条  ");
    second.queue_id = "second".into();
    second.version = 7;
    second.seq = 2;
    let mut tray = view().w_full().flex_col();
    for (idx, row) in [&first, &second].into_iter().enumerate() {
        tray = tray.child(action_row(
            theme,
            true,
            idx,
            row,
            view().flex_1().child(text(row.preview_text.clone())),
            |action, selected| Some(move || record(&selected, action)),
        ));
    }
    tray.child(resume_button(theme, true, &first, record))
        .child(
            nsh_core::element::input()
                .test_id("composer")
                .value(move || draft.get())
                .on_change(move |v: &str| draft.set(v.to_owned())),
        )
        .child(text(move || {
            let expected = [
                (Action::SendNow, "second".to_string(), 7),
                (Action::WithdrawToEdit, "second".to_string(), 7),
                (Action::Cancel, "first".to_string(), 1),
                (Action::ResumeQueue, "first".to_string(), 1),
            ];
            if events.get() == expected && draft.get() == "保留这段新输入" {
                "exact commands"
            } else {
                "waiting"
            }
        }))
}

#[test]
fn tray_buttons_pass_the_selected_version_and_leave_the_composer_intact() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Gestures>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(660.), px(370.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("id:composer").unwrap();
    app.type_text("id:composer", "保留这段新输入").unwrap();
    for id in [
        "id:queued-row-1-send-now",
        "id:queued-row-1-edit",
        "id:queued-row-0-delete",
        "id:queued-messages-resume",
    ] {
        app.press(id).unwrap();
    }
    app.wait_for("exact commands").unwrap();
}

fn original(text: &str) -> QueuedMessageItem {
    let mut paste = nsh_core::PasteEvent::new("");
    for red in [11, 62] {
        paste.files.push(nsh_core::PastedFile::new(
            "same.png",
            "image/png",
            nsh_core::image::rgba_png(1, 1, &[red, 9, 8, 255]),
        ));
    }
    let parts = crate::ui::composer::attachments::attachments_from_paste(&paste, "test").0;
    assert_eq!(parts.len(), 2);
    assert_ne!(parts[0].id, parts[1].id);
    assert_ne!(parts[0].data_url, parts[1].data_url);
    QueuedMessageItem {
        queue_id: "frozen".into(),
        target_id: "L".into(),
        target_kind: peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat,
        seq: 1,
        version: 1,
        full_text: text.into(),
        preview_text: "preview".into(),
        status: "queued".into(),
        attachment_count: 2,
        attachments: parts.iter().map(payload_to_queued_meta).collect(),
        ..Default::default()
    }
}

#[component]
fn Transfer() -> impl IntoElement {
    let (bridge, row) = ROOT.lock().unwrap().take().unwrap();
    provide_context(bridge.clone());
    let key = Key::Bot("w".into(), "L".into());
    let editor = crate::ui::drafts::bind(key, Draft::default());
    let owner = use_context::<crate::state::drafts::Editor>().unwrap();
    let text_value = editor.text;
    let files = editor.files;
    let guard = EditorGuard::new();
    let revision = guard.revision.get_untracked();
    let callbacks = QueueStripCallbacks {
        editor: "L".into(),
        guard,
        accept: Rc::new(move |take| {
            if !bridge.drafts.lock().unwrap().can_take_back(&owner) {
                return false;
            }
            take.install(text_value, files)
        }),
    };
    // Only this view helper is under test. There is no connection, write
    // authorization, or simulated original execution result in this fixture.
    let mut bad = row.clone();
    bad.attachments.pop();
    assert!(!callbacks.transfer(&bad, revision, true));
    let mut bad = row.clone();
    bad.attachments[0].data_url.as_mut().unwrap().pop();
    assert!(!callbacks.transfer(&bad, revision, true));
    let mut bad = row.clone();
    bad.attachments[1].id = bad.attachments[0].id.clone();
    assert!(!callbacks.transfer(&bad, revision, true));
    assert!(callbacks.transfer(&row, revision, false));
    assert!(files.get_untracked().is_empty() && text_value.get_untracked().is_empty());
    let theme = signal(FrostTheme::Paper);
    let checked = signal(false);
    let button = peer_pressable(theme, "取回", move || {
        checked.set(callbacks.transfer(&row, revision, true));
    })
    .test_id("confirm-selected")
    .h(px(32.))
    .child(text("取回"));
    view()
        .w_full()
        .flex_col()
        .child(
            nsh_core::element::input()
                .test_id("draft")
                .value(move || text_value.get())
                .on_change(move |v: &str| {
                    guard.changed();
                    text_value.set(v.to_owned());
                }),
        )
        .child(button)
        .child(text(move || {
            if checked.get() && files.with(|f| f.len() == 2) {
                "transfer complete"
            } else if text_value.get() == "后来输入的内容" {
                "new draft kept"
            } else {
                "no transfer"
            }
        }))
}

#[test]
fn takeback_restores_whitespace_and_both_original_images_once_or_keeps_the_newer_input() {
    for (text, edit) in [("  原 文 \n ", false), ("", false), ("old", true)] {
        let bridge = RuntimeBridge::new_isolated();
        let row = original(text);
        *ROOT.lock().unwrap() = Some((bridge.clone(), row.clone()));
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Transfer>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.viewport = nsh_core::geometry::Size::new(px(850.), px(420.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.first_render().unwrap();
        app.wait_for("id:confirm-selected").unwrap();
        if edit {
            app.type_text("id:draft", "后来输入的内容").unwrap();
        }
        app.press("id:confirm-selected").unwrap();
        app.wait_for(if edit {
            "new draft kept"
        } else {
            "transfer complete"
        })
        .unwrap();
        let read = || {
            bridge
                .drafts
                .lock()
                .unwrap()
                .read(&Key::Bot("w".into(), "L".into()))
                .unwrap()
        };
        let result = read();
        if edit {
            assert_eq!(result.text, "后来输入的内容");
            assert!(result.files.is_empty());
        } else {
            assert_eq!(result.text, row.full_text);
            assert_eq!(
                result
                    .files
                    .iter()
                    .map(payload_to_queued_meta)
                    .collect::<Vec<_>>(),
                row.attachments
            );
        }
        app.press("id:confirm-selected").unwrap();
        assert_eq!(read(), result);
    }
}
