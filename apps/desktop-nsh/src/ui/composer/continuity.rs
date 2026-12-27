//! One window owns these drafts. Reactive remounts replace view-local signals,
//! so only editor data (never a signal or an execution decision) outlives them.
use super::*;
use nsh_core::element::{Input, Selection};
use std::{cell::RefCell, collections::HashMap};

type Key = (String, String);
#[derive(Clone, Default)]
pub(crate) struct ComposerMemory(Rc<RefCell<HashMap<Key, Rc<RefCell<Draft>>>>>);
#[derive(Default)]
struct Draft {
    text: String,
    quote: Option<QuoteReference>,
    attachments: Vec<ComposerAttachmentPayload>,
    selection: Option<(u32, u32)>,
    focused: bool,
}

pub(super) fn editor(
    key: Key,
    guard: queue_strip::EditorGuard,
    text: Signal<String>,
    quote: Signal<Option<QuoteReference>>,
    attachments: Signal<Vec<ComposerAttachmentPayload>>,
) -> Input {
    let Some(memory) = use_context::<ComposerMemory>() else {
        return guard.track(input());
    };
    let bound = use_context::<crate::state::drafts::Key>().is_some();
    let state = {
        let mut drafts = memory.0.borrow_mut();
        for (other, draft) in drafts.iter() {
            if other != &key {
                draft.borrow_mut().focused = false;
            }
        }
        drafts
            .entry(key)
            .or_insert_with(|| {
                Rc::new(RefCell::new(Draft {
                    text: text.get_untracked(),
                    quote: if bound { None } else { quote.get_untracked() },
                    attachments: if bound {
                        Vec::new()
                    } else {
                        attachments.get_untracked()
                    },
                    ..Draft::default()
                }))
            })
            .clone()
    };
    let mut field = input();
    {
        let saved = state.borrow();
        // A bound editor was already hydrated by Book. Cached focus and
        // selection may not restore a submitted draft on a later mount.
        if !bound {
            text.set(saved.text.clone());
            quote.set(saved.quote.clone());
            attachments.set(saved.attachments.clone());
        }
        if let Some(range) = saved.selection
            && text.get_untracked() == saved.text
        {
            field = field.selected_range(range);
        }
        field = field.auto_focus(saved.focused);
    }
    let draft = state.clone();
    effect(move || {
        let mut saved = draft.borrow_mut();
        saved.text = text.get();
        if !bound {
            saved.quote = quote.get();
            saved.attachments = attachments.get();
        }
        if saved.text.is_empty() {
            saved.selection = None;
        }
    });
    let focused = state.clone();
    let blurred = state.clone();
    field
        .on_focus(move || {
            focused.borrow_mut().focused = true;
            guard.changed();
        })
        .on_blur(move || {
            blurred.borrow_mut().focused = false;
            guard.changed();
        })
        .on_selection_change(move |sel: &Selection| {
            guard.selection(sel);
            state.borrow_mut().selection = Some((sel.start, sel.end))
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ui::i18n::Locale;
    use nsh_core::{geometry::Size, platform::Os};
    use std::sync::{Mutex, atomic::AtomicBool};
    // Headless roots have no constructor arguments. Serialize these two fixtures
    // and keep every event behind an explicit barrier, independent of CPU load.
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static KEY: Mutex<Option<Key>> = Mutex::new(None);
    static RESET: AtomicBool = AtomicBool::new(false);
    static REBUILT: AtomicBool = AtomicBool::new(false);
    static SENT_TEXTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
    #[component]
    fn ResetRoot() -> impl IntoElement {
        provide_context(ComposerMemory::default());
        let reset = signal(false);
        let _reset_task = spawn(async move {
            while !RESET.load(std::sync::atomic::Ordering::SeqCst) {
                nsh_core::element::timer(Duration::from_millis(15)).await;
            }
            reset.set(true);
        });
        view().child(dynamic(move || {
            let restarted = reset.get();
            if restarted {
                REBUILT.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            let theme = signal(FrostTheme::Paper);
            let strings = UiStrings::for_locale(Locale::ZhCn);
            let draft = signal(String::new());
            let quote = signal((!restarted).then(|| QuoteReference {
                message_id: "ref".into(),
                ..Default::default()
            }));
            let attachments = signal(if restarted {
                vec![]
            } else {
                vec![ComposerAttachmentPayload {
                    id: "att".into(),
                    ..Default::default()
                }]
            });
            let runtime_pop = signal(false);
            let airspace = OverlayAirspaceCoordinator::new();

            let (workspace_id, conversation_id) = KEY.lock().unwrap().clone().unwrap();
            bot_composer_view(ComposerViewProps {
                theme,
                strings,
                workspace_id,
                conversation_id,
                bot_name: "Peer".to_owned(),
                draft,
                quote,
                attachments,
                prediction_from_core: None,
                generating: signal(false),
                editor: element_ref(),
                narrow_three_pane: false,
                access_level: WorkspaceAccessLevel::FullAccess,
                git_overview: None,
                runtime_catalog: RuntimeCatalogState::default(),
                active_runtime: None,
                runtime_popover_open: runtime_pop,
                airspace,
                callbacks: ComposerCallbacks {
                    on_send: Rc::new(|click| {
                        let d = click.draft;
                        if let Ok(mut guard) = SENT_TEXTS.lock() {
                            guard.push((
                                d.text,
                                d.quote.unwrap().message_id,
                                d.files[0].id.clone(),
                            ));
                        }
                        true
                    }),
                    on_stop: Rc::new(|| {}),
                    on_locate_quote: Rc::new(|_| {}),
                    on_switch_runtime: Rc::new(|_, _| {}),
                    on_set_access: Rc::new(|_| {}),
                    on_set_git_base: Rc::new(|_, _| {}),
                    on_request_prediction: Rc::new(|_| {}),
                    on_cancel_prediction: Rc::new(|_| {}),
                },
            })
        }))
    }

    #[tokio::test]
    async fn remount_preserves_draft_quote_attachment_selection_and_focus() {
        let rebuild = prepare_draft("ws-ime".into(), "conv-ime".into()).await;
        rebuild();
    }

    pub(crate) async fn prepare_draft(workspace: String, logical: String) -> impl FnOnce() {
        use std::sync::atomic::Ordering;
        let guard = SERIAL.lock().await;
        *KEY.lock().unwrap() = Some((workspace, logical));
        SENT_TEXTS.lock().unwrap().clear();
        RESET.store(false, Ordering::SeqCst);
        REBUILT.store(false, Ordering::SeqCst);
        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ResetRoot>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(px(1280.), px(860.));
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.type_text("给 Peer 发消息，Enter 发送，Shift+Enter 换行…", "abcd")
            .unwrap();
        app.press_key("mod+a").unwrap();
        move || {
            let _guard = guard;
            RESET.store(true, Ordering::SeqCst);
            for _ in 0..100 {
                app.wait(Duration::from_millis(20)).unwrap();
                if REBUILT.load(Ordering::SeqCst) {
                    break;
                }
            }
            assert!(REBUILT.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(
                app.screen()
                    .input_text("给 Peer 发消息，Enter 发送，Shift+Enter 换行…")
                    .unwrap(),
                Some("abcd")
            );
            app.press_key("shift+x").unwrap();
            app.press_key("enter").unwrap();
            assert_eq!(
                *SENT_TEXTS.lock().unwrap(),
                [("X".into(), "ref".into(), "att".into())]
            );
        }
    }
}
