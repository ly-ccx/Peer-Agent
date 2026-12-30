//! Full-featured Frost v2 Composer (`BotComposer.tsx` 1:1):
//! - Adaptive multiline input (`Enter` submits, `Shift+Enter` newline) with strict
//!   CJK / macOS `NSTextInputClient` IME composition guard;
//! - ADR 115 ghost input prediction (debounced one-shot request on edit, zero idle
//!   timer, `Tab` accept, `Esc`/edit/blur cancel);
//! - QuoteChip & Attachment strip (`+` native picker, file drop, clipboard image
//!   paste with 48 MiB ceiling);
//! - Bottom toolbar with narrow-column responsive compaction (left permission +
//!   worktree baseline pills compact automatically in 3-pane `1280pt` mode so
//!   right unified runtime+model+effort capsule & circular G-tier send/stop CTA
//!   never overflow).

#![forbid(unsafe_code)]

use std::{
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nsh_core::{
    element::{View, input, on_key_with},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        ComposerAttachmentPayload, GitOverviewState, InputPredictionCandidate,
        InputPredictionRequest, QuoteReference, RuntimeBinding, RuntimeCatalogState,
        WorkspaceAccessLevel,
    },
    ui::{
        airspace::OverlayAirspaceCoordinator,
        composer::{
            attachments::{
                MAX_ATTACHMENT_BYTES, attachment_error_message, attachments_from_drop_uris_checked,
                attachments_from_local_paths, attachments_from_paste,
                attachments_from_picked_files, composer_attachments_strip, composer_quote_bar,
                stage_local_attachments,
            },
            ime::{GhostPredictionState, ImeCompositionGuard},
            runtime_capsule::{unified_runtime_capsule_trigger, unified_runtime_popover_overlay},
            worktree_pill::{access_scope_trigger, worktree_baseline_trigger},
        },
        controls::{field_keys::focused_keys, icon_button},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PILL},
    },
};

pub mod attachments;
pub(crate) mod continuity;
pub mod ime;
pub mod queue_strip;
pub mod runtime_capsule;
mod telemetry;
pub mod worktree_pill;

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Typed callback emitted when the user submits text, an optional quote, and attachments.
pub struct ComposerSubmission {
    pub(crate) input_id: String,
    pub(crate) point: Option<crate::state::drafts::EditPoint>,
    pub(crate) draft: crate::state::drafts::Draft,
}
pub type SendMessageCallback = Rc<dyn Fn(ComposerSubmission) -> bool>;

/// Callback bundle wired into [`bot_composer_view`].
#[derive(Clone)]
pub struct ComposerCallbacks {
    pub on_send: SendMessageCallback,
    pub on_stop: Rc<dyn Fn()>,
    pub on_locate_quote: Rc<dyn Fn(String)>,
    pub on_switch_runtime: crate::ui::composer::runtime_capsule::DirectCommit,
    pub on_set_access: Rc<dyn Fn(WorkspaceAccessLevel)>,
    pub on_set_git_base: Rc<dyn Fn(String, String)>,
    pub on_request_prediction: Rc<dyn Fn(InputPredictionRequest)>,
    pub on_cancel_prediction: Rc<dyn Fn(String)>,
}

/// Props controlling the Composer surface and its responsive 3-pane compaction.
pub struct ComposerViewProps {
    pub theme: Signal<FrostTheme>,
    pub strings: UiStrings,
    pub workspace_id: String,
    pub conversation_id: String,
    pub bot_name: String,
    pub draft: Signal<String>,
    pub quote: Signal<Option<QuoteReference>>,
    pub attachments: Signal<Vec<ComposerAttachmentPayload>>,
    pub prediction_from_core: Option<InputPredictionCandidate>,
    pub generating: Signal<bool>,
    pub editor: ElementRef,
    pub narrow_three_pane: bool,
    pub access_level: WorkspaceAccessLevel,
    pub git_overview: Option<GitOverviewState>,
    pub runtime_catalog: RuntimeCatalogState,
    pub active_runtime: Option<RuntimeBinding>,
    pub runtime_popover_open: Signal<bool>,
    pub airspace: OverlayAirspaceCoordinator,
    pub callbacks: ComposerCallbacks,
}

fn dock_insets() -> View {
    view().w_full().items_center().px(px(16.)).flex_shrink_0()
}
pub(crate) fn dock_frame() -> View {
    dock_insets().pb(px(14.))
}
/// Use the same horizontal constraints inside the measured pane and each list row.
pub(crate) fn aligned_with_dock(content: impl IntoElement) -> View {
    dock_insets().min_w_0().child(dock_column().child(content))
}
pub(crate) fn dock_column() -> View {
    view()
        .w_full()
        .max_w(px(680.))
        .min_w_0()
        .flex_shrink_0()
        .flex_col()
}
pub(crate) fn dock_card(theme: Signal<FrostTheme>, dragging_files: Signal<bool>) -> View {
    super::surface_effects::island(theme.get(), super::theme::RADIUS_DOCK)
        .w_full()
        .flex_shrink_0()
        .pl(px(12.0))
        .pr(px(10.0))
        .py(px(10.0))
        .bg(move || {
            let pal = theme.get().palette();
            if dragging_files.get() {
                pal.paper_hover
            } else {
                pal.control_composer.opacity(0.)
            }
        })
        .style_with(move |s| {
            if dragging_files.get() {
                s.outline(px(1.5))
                    .outline_color(theme.get().palette().hairline_strong)
            } else {
                s
            }
        })
        .focus_within(move |s| {
            let t = theme.get();
            s.bg(t
                .palette()
                .control_composer
                .opacity(if t.is_dark() { 0.06 } else { 0.14 }))
        })
        .flex_col()
        .gap(px(8.0))
}

pub(super) fn queue_key(
    ws: String,
    fallback: String,
) -> Memo<crate::state::worker_queue::QueueTargetKey> {
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    computed(move || {
        let cid = live
            .and_then(|f| f.live.with(|s| s.main_runtime_conversation_id(&ws)))
            .unwrap_or_else(|| fallback.clone());
        crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), cid)
    })
}

pub fn bot_composer_view(props: ComposerViewProps) -> View {
    #[cfg(test)]
    if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
        probe
            .composer_mounts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let ComposerViewProps {
        theme,
        strings,
        workspace_id,
        conversation_id,
        bot_name,
        draft,
        quote,
        attachments,
        prediction_from_core,
        generating,
        editor,
        narrow_three_pane,
        access_level,
        git_overview,
        runtime_catalog,
        active_runtime,
        runtime_popover_open,
        airspace,
        callbacks,
    } = props;

    let active_runtime =
        crate::ui::runtime_fields::RuntimeFields::binding(workspace_id.clone(), active_runtime);
    let runtime_anchor = signal(nsh_core::element::element_ref());
    let usage = telemetry::indicator(
        theme,
        strings.locale.is_zh(),
        workspace_id.clone(),
        airspace,
    );

    let ime_guard = signal(ImeCompositionGuard::new());
    let editor_guard = queue_strip::EditorGuard::new();
    let last_submit = signal(None::<String>);
    effect(move || {
        draft.with(|_| ());
        quote.with(|_| ());
        attachments.with(|_| ());
        last_submit.set(None);
        editor_guard.changed();
    });
    let composing = signal(false);
    provide_context(runtime_capsule::EditorComposition(composing));
    let pred_state = signal(GhostPredictionState::default());
    let attachment_notice: Signal<Option<&'static str>> = signal(None);
    let dragging_files = signal(false);
    let composer_instance_id = format!("composer:{workspace_id}");

    // Sync any newly arrived Core prediction matching current draft version.
    if let Some(cand) = prediction_from_core {
        pred_state.update(|ps| {
            if ps.candidate.as_ref().map(|c| &c.request_id) != Some(&cand.request_id) {
                ps.candidate = Some(cand);
            }
        });
    }

    let p = theme.get().palette();
    let ring = p.focus_ring;
    let placeholder = format!("给 {bot_name} {}", strings.composer_placeholder_suffix);

    let queue_target_key = queue_key(workspace_id.clone(), conversation_id.clone());
    let bridge_for_send = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        .unwrap_or_else(crate::state::RuntimeBridge::global);

    let visible = crate::ui::drafts::visible(&workspace_id);
    let draft_key = use_context::<crate::state::drafts::Key>();
    let owner = use_context::<crate::state::drafts::Editor>();
    let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let mark_edit = {
        let owner = owner.clone();
        let bridge = bridge_for_send.clone();
        Rc::new(move || {
            if let Some(editor) = &owner
                && let Ok(mut book) = bridge.drafts.lock()
            {
                book.change(editor);
            }
        })
    };
    let composition_owner = owner.clone();
    let composition_bridge = bridge_for_send.clone();
    if let Some(editor) = owner.clone()
        && let Some(fields) = fields
    {
        let bridge = std::sync::Arc::clone(&bridge_for_send);
        effect(move || {
            let _ = fields.live.with(|s| s.draft_epoch);
            if composing.get() {
                return;
            }
            let sent = crate::state::drafts::Draft {
                text: draft.get_untracked(),
                quote: quote.get_untracked(),
                files: attachments.get_untracked(),
                ..Default::default()
            };
            if bridge.clear_editor(&editor, &sent) {
                batch(|| {
                    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                    editor_guard.cleared_after_receipt();
                    draft.set(String::new());
                    quote.set(None);
                    attachments.set(Vec::new());
                    attachment_notice.set(None);
                });
            }
        });
    }

    let tray_key = draft_key.clone();
    let send_action = {
        let on_send = Rc::clone(&callbacks.on_send);
        let cancel_pred = Rc::clone(&callbacks.on_cancel_prediction);
        let cid = composer_instance_id.clone();

        let bridge_send = std::sync::Arc::clone(&bridge_for_send);
        let owner = owner.clone();

        Rc::new(move || {
            if !visible.get_untracked()
                || composing.get_untracked()
                || !ime_guard.with_untracked(|g| g.should_submit_on_enter(false, false, now_ms()))
            {
                return;
            }
            let qkey = queue_target_key.get_untracked();
            if bridge_send.has_rpc_client()
                && (qkey.target_id.is_empty() || qkey.target_id.starts_with("bot:"))
            {
                attachment_notice.set(Some(if strings.locale.is_zh() {
                    "会话尚未就绪，草稿已保留"
                } else {
                    "Conversation not ready. Your draft is unchanged."
                }));
                return;
            }
            let text_val = draft.get_untracked();
            let atts = attachments.get_untracked();
            if text_val.trim().is_empty() && atts.is_empty() {
                return;
            }
            let q = quote.get_untracked();
            if draft_key.is_some() && crate::state::drafts::needs_staging(&atts) {
                attachment_notice.set(Some(if strings.locale.is_zh() {
                    "附件尚未就绪。请稍候或重新选择文件。"
                } else {
                    "An attachment isn’t ready. Wait or select the file again."
                }));
                return;
            }
            if !crate::state::drafts::unique_files(&atts) {
                attachment_notice.set(Some(if strings.locale.is_zh() {
                    "部分附件无法区分，请核对后再发送。"
                } else {
                    "Some attachments can’t be distinguished. Review them before sending."
                }));
                return;
            }
            let value = crate::state::drafts::Draft {
                text: text_val,
                quote: q,
                files: atts,
                ..Default::default()
            };
            if let Some(key) = &draft_key
                && !bridge_send
                    .drafts
                    .lock()
                    .is_ok_and(|book| !book.blocked(key, &value))
            {
                attachment_notice.set(Some(if strings.locale.is_zh() {
                    "未发送。请先核对之前的消息，当前草稿未改动。"
                } else {
                    "Not sent. Check the earlier messages. Your draft is unchanged."
                }));
                return;
            }
            let source = fields.and_then(|fields| {
                fields.live.with_untracked(|s| {
                    (s.main_runtime_conversation_id(&qkey.workspace_id).as_ref()
                        == Some(&qkey.target_id))
                    .then(|| s.capture_input_source(&qkey.workspace_id))
                    .flatten()
                })
            });
            let point = owner
                .as_ref()
                .zip(source)
                .and_then(|(editor, source)| bridge_send.edit_point(editor, source));
            let input_id = crate::ui::shell::next_op_id("inp");
            if !on_send(ComposerSubmission {
                input_id: input_id.clone(),
                point,
                draft: value,
            }) {
                attachment_notice.set(Some(crate::state::send_check::unsupported(
                    strings.locale.is_zh(),
                )));
                return;
            }
            last_submit.set(Some(input_id));
            attachment_notice.set(None);
            pred_state.update(GhostPredictionState::dismiss);
            cancel_pred(cid.clone());
        })
    };

    let has_content = computed(move || {
        draft.with(|s| !s.trim().is_empty()) || attachments.with(|items| !items.is_empty())
    });
    let send_on_submit = Rc::clone(&send_action);
    let send_on_button = Rc::clone(&send_action);
    let stop_on_button = Rc::clone(&callbacks.on_stop);

    // One-shot debounced ADR 115 input prediction trigger (ZERO idle polling timers).
    let ws_for_pred = workspace_id.clone();
    let drop_owner = crate::ui::drafts::Resident::current(&workspace_id);
    let paste_owner = drop_owner.clone();
    let pick_owner = drop_owner.clone();

    let cid_for_pred = composer_instance_id.clone();
    let req_pred_cb = Rc::clone(&callbacks.on_request_prediction);
    let cancel_pred_change = Rc::clone(&callbacks.on_cancel_prediction);
    let cancel_pred_key = Rc::clone(&callbacks.on_cancel_prediction);
    let cid_key = composer_instance_id.clone();
    focused_keys(
        editor,
        move || {
            !airspace.is_active()
                && !composing.get()
                && pred_state.with(|ps| ps.preview_text().is_some_and(|s| !s.is_empty()))
        },
        move |options| {
            on_key_with("tab", options, move |_| {
                let mut accepted = None;
                let cur = draft.get_untracked();
                pred_state.update(|ps| accepted = ps.accept(&cur));
                if let Some(next_text) = accepted {
                    draft.set(next_text);
                }
            });
            let cancel = Rc::clone(&cancel_pred_key);
            let cid = cid_key.clone();
            on_key_with("escape", options, move |_| {
                pred_state.update(GhostPredictionState::dismiss);
                cancel(cid.clone());
            });
        },
    );

    // While access metadata loads, expose only the quote deliberately picked
    // for this conversation. Never unmask an older draft or its attachments.
    let pending_owner = crate::ui::drafts::Resident::current(&workspace_id);
    let pending_locate = Rc::clone(&callbacks.on_locate_quote);
    let waiting_quote = dynamic(move || {
        if visible.get() {
            return None;
        }
        let current = pending_owner.as_ref()?;
        let q = quote.get()?;
        if !current.pending_quote(&q) {
            return None;
        }
        let zh = strings.locale.is_zh();
        let owner = current.clone();
        Some(
            dock_card(theme, signal(false))
                .test_id("pending-quote")
                .child(composer_quote_bar(
                    theme,
                    strings,
                    &q,
                    Rc::clone(&pending_locate),
                    Rc::new(move || quote.set(None)),
                ))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            text(if zh {
                                "引用已保留，正在读取会话权限"
                            } else {
                                "Quote kept. Checking conversation access."
                            })
                            .flex_1()
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
                        )
                        .child(crate::ui::controls::secondary_button(
                            theme,
                            if zh { "重新读取" } else { "Refresh" },
                            None,
                            move || {
                                if owner.pending_quote(&q) {
                                    owner.bridge.send_worker_command(
                                        crate::state::AppCommand::ReadAccess(
                                            owner.workspace.clone(),
                                        ),
                                    );
                                }
                            },
                        )),
                ),
        )
    });

    let card = dock_card(theme, dragging_files)
        .test_id("composer-card")
        .on_file_drag_enter(move |_: &FileDragEvent| dragging_files.set(true))
        .on_file_drag_leave(move || dragging_files.set(false))
        .on_file_drop(move |ev: &FileDropEvent| {
            dragging_files.set(false);
            let (mut added, drop_err) = attachments_from_drop_uris_checked(&ev.uris, "drop");
            let (picked, too_big) = attachments_from_picked_files(ev.files.clone(), "dropf");
            attachments::merge_native_files(&mut added, picked);
            if let Some(code) = drop_err {
                attachment_notice.set(Some(attachment_error_message(code, strings)));
            } else if too_big {
                attachment_notice.set(Some(strings.composer_attachment_too_large));
            } else if !added.is_empty() {
                attachment_notice.set(None);
            }
            if !added.is_empty() {
                stage_local_attachments(
                    drop_owner.as_ref(),
                    &added,
                    attachments,
                    attachment_notice,
                    strings,
                );
            }
        })
        // Optional QuoteChip strip
        .child(dynamic(move || {
            if !visible.get() {
                return None;
            }
            let q = quote.get()?;
            Some(composer_quote_bar(
                theme,
                strings,
                &q,
                Rc::clone(&callbacks.on_locate_quote),
                Rc::new(move || {
                    quote.set(None);
                    editor.focus();
                }),
            ))
        }))
        // Optional Attachment chips strip
        .child(dynamic(move || {
            if !visible.get() {
                return None;
            }
            let list = attachments.get();
            (!list.is_empty()).then(|| {
                composer_attachments_strip(
                    theme,
                    &list,
                    Rc::new(move |index, expected| {
                        attachments.update(|items| {
                            if items.get(index) == Some(expected) {
                                items.remove(index);
                            }
                        });
                    }),
                )
            })
        }))
        // The shell frame is intentionally stable across receipts. Observe the
        // exact negative reply here, without remounting or clearing the editor.
        .child({
            let bridge = bridge_for_send.clone();
            let tick = use_context::<crate::state::worker_queue::WorkerQueueTick>();
            let refusal = computed(move || {
                let id = last_submit.get()?;
                fields?
                    .live
                    .with(|s| crate::state::send_check::composer_refusal(s, &id))
            });
            dynamic(move || {
                if !visible.get() || attachment_notice.get().is_some() {
                    return None;
                }
                let message = refusal.get()?;
                if let Some(tick) = &tick {
                    tick.0.get();
                }
                let key = queue_target_key.get();
                let hint = queue_strip::refused_send_hint(&bridge, &key, strings.locale.is_zh());
                Some(
                    view()
                        .test_id("composer-send-refused")
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .child(
                            text(format!("{message}{hint}"))
                                .w_full()
                                .min_w_0()
                                .text_size(px(FONT_SIZE_META))
                                .text_color(theme.get().palette().state_warn),
                        ),
                )
            })
        })
        // Optional attachment validation / staging error notice
        .child(dynamic(move || {
            let message = attachment_notice.get()?;
            let pal = theme.get().palette();
            Some(
                text(message)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(pal.state_danger),
            )
        }))
        // Multiline native editor with strict CJK IME guard, clipboard paste, and
        // dedicated offset placeholder overlay so macOS NSTextView's x=0 caret
        // never collides with the first placeholder glyph (`给`).
        // While a popover covers the composer (`airspace.is_active()`), hide the
        // native AppKit NSTextView pad and mirror any typed draft statically so
        // NSTextView's I-beam cursorRect never bleeds through onto popover controls
        // such as `思考力度` (r45f Fix 14).
        .child({
            let editor_occluded = computed(move || airspace.is_active() && !composing.get());
            let editor_height = signal(36.0_f32);
            let placeholder_overlay = placeholder.clone();
            view()
                .w_full()
                .min_h(move || px(editor_height.get().max(36.0)))
                .relative()
                .child(
                    continuity::editor(
                        match use_context::<crate::state::drafts::Key>() {
                            Some(crate::state::drafts::Key::Bot(ws, id)) => (ws, id),
                            _ => (workspace_id.clone(), conversation_id.clone()),
                        },
                        editor_guard,
                        draft,
                        quote,
                        attachments,
                    )
                    .w_full()
                    .min_h(px(36.0))
                    .max_h(px(140.0))
                    .multiline(true)
                    .submit_behavior(SubmitBehavior::Submit)
                    .test_id("message-editor")
                    .element_ref(&editor)
                    .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                        if !editor_occluded.get_untracked()
                            && b.size.height.0 >= 36.0
                            && (editor_height.get_untracked() - b.size.height.0).abs() > 0.5
                        {
                            editor_height.set(b.size.height.0);
                        }
                    })
                    .pointer_events(move || {
                        if editor_occluded.get() {
                            nsh_core::PointerEvents::None
                        } else {
                            nsh_core::PointerEvents::Auto
                        }
                    })
                    .style_with(move |s| if editor_occluded.get() { s.hidden() } else { s })
                    .paste_behavior(nsh_core::PasteBehavior::Report)
                    .paste_max_size(MAX_ATTACHMENT_BYTES)
                    .text_size(px(FONT_SIZE_BODY))
                    .text_color(p.graphite_base)
                    .placeholder("")
                    .placeholder_color(p.graphite_fade)
                    .caret_color(p.graphite_base)
                    .value(move || {
                        if visible.get() {
                            draft.get()
                        } else {
                            String::new()
                        }
                    })
                    .on_composition_change(move |comp: &Composition| {
                        editor_guard.changed();
                        if let Some(owner) = &composition_owner
                            && let Ok(mut book) = composition_bridge.drafts.lock()
                        {
                            book.composition(owner, comp.composing || !comp.text.is_empty());
                        }
                        composing.set(comp.composing || !comp.text.is_empty());
                        ime_guard.update(|g| g.on_composition_change(comp, now_ms()));
                    })
                    .on_paste(move |ev: &PasteEvent| {
                        let (pasted, too_big) = attachments_from_paste(ev, "clip");
                        let text = attachments::paste_text(ev, &pasted);
                        if !text.is_empty() {
                            editor.insert_text(text);
                        }
                        if too_big {
                            attachment_notice.set(Some(strings.composer_attachment_too_large));
                        } else if !pasted.is_empty() {
                            attachment_notice.set(None);
                        }
                        if !pasted.is_empty() {
                            stage_local_attachments(
                                paste_owner.as_ref(),
                                &pasted,
                                attachments,
                                attachment_notice,
                                strings,
                            );
                        }
                    })
                    .on_change(move |next: &str| {
                        if !visible.get_untracked() {
                            return;
                        }
                        editor_guard.changed();
                        mark_edit();
                        let next_owned = next.to_owned();
                        crate::state::reads::trace("editor-change");
                        draft.set(next_owned.clone());
                        let ver = {
                            let mut v = 0i64;
                            pred_state.update(|ps| v = ps.on_draft_changed());
                            v
                        };
                        cancel_pred_change(cid_for_pred.clone());

                        // Schedule a single one-shot debounce for ADR 115 input prediction
                        // only while non-empty and not generating (zero idle ticker).
                        if !generating.get_untracked() && !next_owned.trim().is_empty() {
                            let req_cb = Rc::clone(&req_pred_cb);
                            let ws = ws_for_pred.clone();
                            let conv = queue_target_key.get_untracked().target_id;
                            if conv.is_empty() || conv.starts_with("bot:") {
                                return;
                            }
                            let cid = cid_for_pred.clone();
                            let quote_id = quote.get_untracked().map(|q| q.message_id);
                            let _one_shot = spawn(async move {
                                nsh_core::element::timer(Duration::from_millis(450)).await;
                                let cur_ver = pred_state.with_untracked(|ps| ps.draft_version);
                                if cur_ver != ver {
                                    return;
                                }
                                let cur_text = draft.get_untracked();
                                let utf16_len = cur_text.encode_utf16().count();
                                req_cb(InputPredictionRequest {
                                    request_id: format!("pred-{ver}"),
                                    workspace_id: ws,
                                    conversation_id: conv,
                                    composer_instance_id: cid,
                                    surface: "desktop_bot".to_owned(),
                                    mode: "continuation".to_owned(),
                                    draft_version: ver,
                                    draft_text: cur_text,
                                    selection_start: utf16_len,
                                    selection_end: utf16_len,
                                    quote_message_id: quote_id,
                                });
                            });
                        }
                    })
                    .on_submit(move |_text: &str| {
                        let allow = ime_guard
                            .with_untracked(|g| g.should_submit_on_enter(false, false, now_ms()));
                        if allow && !airspace.is_active() && !composing.get_untracked() {
                            send_on_submit();
                        }
                    })
                    .label(placeholder),
                )
                .child(when(
                    move || editor_occluded.get() && !draft.with(String::is_empty),
                    move || {
                        view()
                            .test_id("message-editor-occluded-mirror")
                            .absolute()
                            .top(px(0.0))
                            .left(px(6.0))
                            .right(px(0.0))
                            .bottom(px(0.))
                            .overflow_hidden()
                            .pointer_events(nsh_core::PointerEvents::None)
                            .child(
                                text(move || draft.get())
                                    .text_size(px(FONT_SIZE_BODY))
                                    .text_color(move || theme.get().palette().graphite_base),
                            )
                            .into_element()
                    },
                ))
                .child(when(
                    move || draft.with(String::is_empty) && !composing.get(),
                    move || {
                        view()
                            .test_id("message-editor-placeholder")
                            .absolute()
                            .top(px(0.0))
                            .left(px(6.0))
                            .right(px(0.0))
                            .pointer_events(nsh_core::PointerEvents::None)
                            .child(
                                text(placeholder_overlay.clone())
                                    .truncate()
                                    .text_size(px(FONT_SIZE_BODY))
                                    .text_color(theme.get().palette().graphite_fade),
                            )
                            .into_element()
                    },
                ))
        })
        // Subtle ADR 115 ghost prediction inline hint (Tab to accept, Esc to dismiss)
        .child(dynamic(move || {
            let preview_opt = pred_state.with(|ps| ps.preview_text().map(str::to_owned));
            let preview = preview_opt?;
            let pal = theme.get().palette();
            Some(
                view()
                    .w_full()
                    .px(px(4.0))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        text(preview)
                            .text_size(px(FONT_SIZE_MICRO))
                            .truncate()
                            .flex_1()
                            .text_color(pal.graphite_mute),
                    )
                    .child(
                        text(strings.composer_prediction_hint)
                            .text_size(px(FONT_SIZE_MICRO))
                            .whitespace_nowrap()
                            .text_color(pal.graphite_mute),
                    ),
            )
        }))
        // Bottom toolbar: left (+ attach, permission pill, worktree pill) & right (runtime capsule + send/stop CTA)
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .flex_shrink_0()
                        .child(
                            icon_button(
                                theme,
                                PeerIconName::Plus,
                                15.0,
                                30.0,
                                strings.composer_add_attachment,
                                || false,
                                move || {
                                    let Some(owner) = pick_owner.clone() else {
                                        return;
                                    };
                                    let Some(point) = owner.point() else {
                                        attachment_notice.set(Some(
                                            crate::state::send_check::unsupported(
                                                strings.locale.is_zh(),
                                            ),
                                        ));
                                        return;
                                    };
                                    let _pick = spawn(async move {
                                        if let Ok(paths) = file_dialog().open_files().await
                                            && !paths.is_empty()
                                            && attachments.try_get().is_some()
                                            && owner.bridge.unchanged(&point, false)
                                        {
                                            let (picked, pick_err) =
                                                attachments_from_local_paths(&paths, "pick");
                                            if let Some(code) = pick_err {
                                                let _ = attachment_notice.try_set(Some(
                                                    attachment_error_message(code, strings),
                                                ));
                                            } else if !picked.is_empty() {
                                                let _ = attachment_notice.try_set(None);
                                            }
                                            if !picked.is_empty() {
                                                stage_local_attachments(
                                                    Some(&owner),
                                                    &picked,
                                                    attachments,
                                                    attachment_notice,
                                                    strings,
                                                );
                                            }
                                        }
                                    });
                                },
                            )
                            .ml(px(-9.0)),
                        )
                        .child(access_scope_trigger(
                            theme,
                            strings,
                            access_level,
                            callbacks.on_set_access,
                            airspace,
                            narrow_three_pane,
                        ))
                        .child(worktree_baseline_trigger(
                            theme,
                            strings,
                            workspace_id,
                            git_overview.as_ref(),
                            callbacks.on_set_git_base,
                            airspace,
                            narrow_three_pane,
                        )),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .flex_grow(1.)
                        .justify_end()
                        .min_w_0()
                        .child(usage)
                        .child(unified_runtime_capsule_trigger(
                            theme,
                            strings,
                            runtime_catalog.clone(),
                            active_runtime,
                            runtime_anchor,
                            runtime_popover_open,
                            airspace,
                            narrow_three_pane,
                            None,
                        ))
                        .child({
                            let stop_dyn = stop_on_button.clone();
                            let send_dyn = send_on_button.clone();
                            let send_extra = send_on_button.clone();
                            let stopping = signal(false);
                            effect(move || {
                                if !generating.get() && stopping.get_untracked() {
                                    stopping.set(false);
                                }
                            });
                            let show_stop = computed(move || generating.get());
                            let show_send =
                                computed(move || !generating.get() || has_content.get());
                            let hover_ms = move || {
                                if crate::ui::motion::reduced() {
                                    0.0
                                } else {
                                    crate::ui::motion::DURATION_HOVER_IN
                                }
                            };
                            let morph_ms = move || {
                                if crate::ui::motion::reduced() {
                                    0.0
                                } else {
                                    crate::ui::motion::DURATION_MORPH_MS
                                }
                            };
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .flex_shrink_0()
                                .child(dynamic(move || {
                                    let stop = stop_dyn.clone();
                                    let send = send_dyn.clone();
                                    if show_stop.get() {
                                        let _ = (morph_ms, ring);
                                        crate::ui::controls::peer_pressable(
                                            theme,
                                            if strings.locale.is_zh() {
                                                "停止回复"
                                            } else {
                                                "Stop reply"
                                            },
                                            move || {
                                                if !stopping.get_untracked() {
                                                    stopping.set(true);
                                                    stop();
                                                }
                                            },
                                        )
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(RADIUS_PILL))
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .bg(move || {
                                            if has_content.get() {
                                                p.control_fill
                                            } else {
                                                p.keycap_bg
                                            }
                                        })
                                        .disabled(move || stopping.get())
                                        .hover(|s| s.opacity(0.88))
                                        .active(move |s| {
                                            let s = s.opacity(0.80);
                                            if crate::ui::motion::reduced() {
                                                s
                                            } else {
                                                s.scale(0.95)
                                            }
                                        })
                                        .test_id("composer-stop")
                                        .label(move || {
                                            if stopping.get() {
                                                if strings.locale.is_zh() {
                                                    "正在停止…"
                                                } else {
                                                    "Stopping…"
                                                }
                                            } else if strings.locale.is_zh() {
                                                "停止回复"
                                            } else {
                                                "Stop reply"
                                            }
                                            .to_owned()
                                        })
                                        .child(dynamic(
                                            move || {
                                                if stopping.get() {
                                                    crate::ui::controls::delayed_spinner(
                                                        move || stopping.get(),
                                                        13.0,
                                                        if has_content.get() {
                                                            p.graphite_base
                                                        } else {
                                                            p.keycap_fg
                                                        },
                                                    )
                                                } else {
                                                    peer_icon(
                                                        PeerIconName::Stop,
                                                        12.0,
                                                        if has_content.get() {
                                                            p.graphite_base
                                                        } else {
                                                            p.keycap_fg
                                                        },
                                                    )
                                                }
                                            },
                                        ))
                                    } else {
                                        crate::ui::controls::peer_pressable(
                                            theme,
                                            strings.composer_send,
                                            move || send(),
                                        )
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(RADIUS_PILL))
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .bg(p.keycap_bg)
                                        .hover(|s| s.opacity(0.88))
                                        .active(move |s| {
                                            let s = s.opacity(0.80);
                                            if crate::ui::motion::reduced() {
                                                s
                                            } else {
                                                s.scale(0.95)
                                            }
                                        })
                                        .test_id("composer-send")
                                        .child(peer_icon(
                                            PeerIconName::ArrowUp,
                                            14.5,
                                            p.keycap_fg,
                                        ))
                                    }
                                }))
                                .child(when(
                                    move || show_stop.get() && show_send.get(),
                                    move || {
                                        let send = send_extra.clone();
                                        let _ = hover_ms;
                                        crate::ui::controls::peer_pressable(
                                            theme,
                                            strings.composer_send,
                                            move || send(),
                                        )
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(p.keycap_bg)
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.opacity(0.88))
                                        .active(move |s| {
                                            let s = s.opacity(0.80);
                                            if crate::ui::motion::reduced() {
                                                s
                                            } else {
                                                s.scale(0.95)
                                            }
                                        })
                                        .test_id("composer-send")
                                        .child(peer_icon(PeerIconName::ArrowUp, 14.5, p.keycap_fg))
                                        .into_element()
                                    },
                                ))
                        }),
                ),
        );

    // Floating popovers linked to OverlayAirspaceCoordinator
    let picker_motion = crate::ui::motion::Presence::popover(move || runtime_popover_open.get());
    let runtime_pop = {
        let cat = runtime_catalog;
        let bind = active_runtime;
        let cb = Rc::clone(&callbacks.on_switch_runtime);
        when(
            move || picker_motion.mounted.get(),
            move || {
                unified_runtime_popover_overlay(
                    picker_motion,
                    theme,
                    strings,
                    cat.clone(),
                    bind,
                    runtime_anchor,
                    runtime_popover_open,
                    airspace,
                    runtime_capsule::direct_commit(Rc::clone(&cb)),
                )
            },
        )
    };

    let queue_tray = dynamic(move || {
        let key = queue_target_key.get();
        let target = key.clone();
        let key_owner = tray_key.clone();
        let mounted = owner.clone();
        let bridge = bridge_for_send.clone();
        queue_strip::queue_strip_slot(
            theme,
            strings,
            key,
            queue_strip::QueueStripCallbacks {
                editor: target.target_id.clone(),
                guard: editor_guard,
                accept: Rc::new(move |take| {
                    if !visible.get_untracked()
                        || queue_target_key.get_untracked() != target
                        || !draft.with_untracked(String::is_empty)
                        || quote.with_untracked(Option::is_some)
                        || !attachments.with_untracked(Vec::is_empty)
                        || key_owner.as_ref().is_some_and(|k| {
                            !bridge.drafts.lock().is_ok_and(|book| {
                                #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                                if take.files.is_some() {
                                    return mounted.as_ref().is_some_and(|e| book.can_take_back(e));
                                }
                                mounted.as_ref().is_some_and(|e| book.owns(e)) && !book.occupied(k)
                            })
                        })
                        || composing.get_untracked()
                        || airspace.is_active()
                        || !ime_guard
                            .with_untracked(|g| g.should_submit_on_enter(false, false, now_ms()))
                    {
                        return false;
                    }
                    take.install(draft, attachments)
                }),
            },
        )
    });

    view()
        .w_full()
        .flex_shrink_0()
        .flex_col()
        .child(waiting_quote)
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_col()
                .style_with(move |s| if visible.get() { s } else { s.hidden() })
                .child(queue_tray)
                .child(card)
                .child(view().absolute().w_full().h(px(0.)).child(runtime_pop)),
        )
}

#[cfg(test)]
#[test]
fn focus_feedback_belongs_to_the_rounded_composer_only() {
    let body = include_str!("mod.rs");
    let (card, rest) = body.split_once("input()").unwrap();
    let (editor, _) = rest.split_once(".label(placeholder)").unwrap();
    assert!(card.contains(".focus_within("));
    for property in [".focus_visible(", ".focus(", ".outline", ".border"] {
        assert!(!editor.contains(property), "inner editor paints {property}");
    }
}

#[cfg(test)]
mod draftguard;
