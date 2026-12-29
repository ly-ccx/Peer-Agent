//! Complete single-Bot Conversation surface combining:
//! - Virtualized 10,000-row message timeline (`message_list.rs`)
//! - Streaming incremental Markdown + KaTeX + highlighted code + Canvas/Mermaid (`markdown.rs`)
//! - Collapsible ADR 162 quiet orchestration rail (`quiet_rail.rs`)
//! - Native Frost v2 interactive cards (`cards.rs`)
//! - Bottom single-line 「需要你 · <摘要> · 打开」 blocked-matter bar
//! - Full-featured Composer (`composer/mod.rs`)

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{
        BotListItem, GitOverviewState, InputPredictionCandidate, InputPredictionRequest,
        QuoteReference, RuntimeCatalogState, WorkspaceAccessLevel,
    },
    state::ConversationThreadState,
    ui::{
        airspace::OverlayAirspaceCoordinator,
        composer::{ComposerCallbacks, ComposerViewProps, SendMessageCallback, bot_composer_view},
        conversation::{
            cards::{AnswerDecisionCallback, CardCallbacks, needs_you_bottom_bar},
            markdown::provide_frost_text_view_theme,
            message_list::virtualized_message_list,
            reply_bubble::MessageRowCallbacks,
        },
        i18n::UiStrings,
        theme::FrostTheme,
    },
};

pub(crate) mod actions;
pub(crate) mod approvals;
pub mod cards;
mod details;
mod lexical;
pub mod markdown;
pub mod message_list;
pub mod quiet_rail;
pub(crate) mod quote;
pub(crate) mod recovery;
pub mod reply_bubble;
pub mod scrubber;

/// Indicates that `shell.rs` mounted the conversation header as an overlay so
/// `bot_conversation_view` paints the top fade directly over the scrolling message
/// list while keeping floating search/scrubber overlays sharp above it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FloatingHeaderOverlay(pub bool);

/// Top-level callbacks connecting the conversation view back to `shell.rs` & `RuntimeBridge`.
#[derive(Clone)]
pub struct BotConversationCallbacks {
    pub on_retry_delivery: Rc<dyn Fn()>,
    pub on_check_status: Rc<dyn Fn()>,
    pub on_retry_input: Rc<dyn Fn(String)>,
    pub on_send_message: SendMessageCallback,
    pub on_stop_response: Rc<dyn Fn(Option<String>)>,
    pub on_load_older: Rc<dyn Fn(Option<String>)>,
    pub on_open_matter: Rc<dyn Fn(String)>,
    pub on_answer_decision: AnswerDecisionCallback,
    pub on_decide_approval: Rc<dyn Fn(String, bool, String)>,
    pub on_act_handoff: Rc<dyn Fn(String, String)>,
    pub on_retry_turn: Rc<dyn Fn(String)>,
    pub on_switch_runtime: crate::ui::composer::runtime_capsule::DirectCommit,
    pub on_set_access: Rc<dyn Fn(WorkspaceAccessLevel)>,
    pub on_set_git_base: Rc<dyn Fn(String, String)>,
    pub on_request_prediction: Rc<dyn Fn(InputPredictionRequest)>,
    pub on_cancel_prediction: Rc<dyn Fn(String)>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_expand_canvas: crate::ui::canvas::ExpandCanvas,
}

/// Renders the live single-Bot conversation column inside the center floating paper card.
#[allow(clippy::too_many_arguments)]
pub fn bot_conversation_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    bot: &BotListItem,
    thread: &ConversationThreadState,
    runtime_catalog: RuntimeCatalogState,
    access_level: WorkspaceAccessLevel,
    git_overview: Option<GitOverviewState>,
    prediction: Option<InputPredictionCandidate>,
    narrow_three_pane: bool,
    runtime_popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: BotConversationCallbacks,
) -> View {
    provide_frost_text_view_theme(theme);
    provide_context(crate::ui::composer::attachments::ImageWorkspace(
        bot.workspace_id.clone(),
    ));

    provide_context(crate::ui::composer::attachments::ImageCache::default());
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let editor = element_ref();
    let read = signal(thread.read.clone());
    let pending = signal(!thread.pending.is_empty() || !thread.decisions.is_empty());
    let messages_sig = signal(thread.display_rows());
    let conversation = signal(thread.logical_conversation_id.clone());
    provide_context(scrubber::ConversationScope(conversation));
    let has_older_sig = signal(thread.has_older);
    let placeholder_sig = signal(
        thread
            .live_turn
            .as_ref()
            .and_then(|lt| lt.visible_placeholder_chars()),
    );
    let highlighted_msg = signal(Option::<String>::None);
    let search = scrubber::ChatSearch::new(editor, airspace);
    let list_ref = element_ref();
    let scrubber_visible = computed(move || messages_sig.with(scrubber::has_scrubber_turns));
    provide_context(scrubber::ScrubberVisible(scrubber_visible));
    let floating_header = use_context::<FloatingHeaderOverlay>().is_some_and(|f| f.0);

    let key = super::drafts::bot_key(bot, &thread.logical_conversation_id);
    provide_context(key.clone());
    let stored = super::drafts::bind(
        key,
        crate::state::drafts::Draft {
            quote: thread.draft_quote.clone(),
            files: thread.draft_attachments.clone(),
            ..Default::default()
        },
    );
    let (draft, quote, attachments) = (stored.text, stored.quote, stored.files);

    recovery::install(
        bot.workspace_id.clone(),
        editor,
        messages_sig,
        draft,
        attachments,
        quote,
    );
    let bridge_q = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        .unwrap_or_else(crate::state::RuntimeBridge::global);
    let queue_tick = use_context::<crate::state::worker_queue::WorkerQueueTick>()
        .map(|t| t.0)
        .unwrap_or_else(|| signal(0));
    let qkey =
        super::composer::queue_key(bot.workspace_id.clone(), bot.effective_conversation_id());
    // Resolve the first logical target while the provisional editor remains
    // mounted. A stale projected id cannot rebind a newer editor.
    if let Some(owner) = super::drafts::Resident::current(&bot.workspace_id) {
        effect(move || {
            let _ = qkey.get();
            let _ = owner.point();
        });
    }
    let queue_state = computed(move || {
        let _ = queue_tick.get();
        bridge_q.worker_queues.get(&qkey.get())
    });

    let conv_active = signal(thread.is_turn_active());
    let conv_has_text = signal(thread.has_visible_streaming_text());
    let conv_brand = signal(thread.active_streaming_brand());
    let conv_active_turn = signal(
        thread
            .live_turn
            .as_ref()
            .filter(|lt| !lt.finished)
            .map(|lt| lt.turn_id.clone()),
    );

    let initial_q = queue_state.get_untracked();
    let generating = if initial_q.has_authoritative_projection() {
        initial_q.show_stop_button()
    } else {
        conv_active.get_untracked()
    };
    let active = signal(if initial_q.has_authoritative_projection() {
        initial_q
            .active_turn_id
            .clone()
            .or_else(|| conv_active_turn.get_untracked())
    } else {
        conv_active_turn.get_untracked()
    });
    let busy = signal(generating);
    let next_before = signal(thread.next_before.clone());
    let notice = signal(thread.delivery.clone());
    let inline_notice = computed(move || {
        let n = notice
            .get()
            .filter(|n| n.unknown && !n.refresh && n.action.is_some())?;
        let id = n.input_id.as_deref()?;
        messages_sig
            .with(|rows| {
                rows.iter()
                    .filter(|m| {
                        m.role == crate::rpc::ConversationRole::User
                            && m.input_id.as_deref() == Some(id)
                    })
                    .take(2)
                    .count()
                    == 1
            })
            .then_some(n)
    });
    provide_context(recovery::InlineCheck {
        ws: bot.workspace_id.clone(),
        notice: inline_notice,
    });
    let banner_sig = signal(thread.needs_you_banner.clone());

    // Single authoritative pure derivation (ADR 176 Domain 1): when Core has published
    // a versioned `ProjectedTurnState` (`state_revision > 0`), `[⏹]`, composer queue
    // admission, and the single bottom `正在处理…` slot all derive from it without drift.
    effect(move || {
        let q = queue_state.get();
        let fallback_active = conv_active.get();
        let fallback_turn = conv_active_turn.get();
        let next_busy = if q.has_authoritative_projection() {
            q.show_stop_button()
        } else {
            fallback_active
        };
        let next_active = if q.has_authoritative_projection() {
            q.active_turn_id.or(fallback_turn)
        } else {
            fallback_turn
        };
        batch(|| {
            if busy.get_untracked() != next_busy {
                busy.set(next_busy);
            }
            if active.with_untracked(|old| old != &next_active) {
                active.set(next_active);
            }
        });
    });

    let show_processing = computed(move || {
        let q = queue_state.get();
        let has_text = conv_has_text.get();
        if q.has_authoritative_projection() {
            q.show_processing_indicator() && !has_text
        } else {
            conv_active.get() && !has_text
        }
    });
    let fallback_badge = crate::ui::runtime_fields::RuntimeFields::badge(bot);
    let processing_brand =
        computed(move || conv_brand.get().unwrap_or_else(|| fallback_badge.get()));

    if let Some(fields) = live {
        let conv_sig = fields.conversation(&bot.workspace_id);
        effect(move || {
            conv_sig.with(|opt| {
                let fallback = ConversationThreadState::default();
                let t = opt.as_ref().unwrap_or(&fallback);
                batch(|| {
                    if conversation.with_untracked(|id| id != &t.logical_conversation_id) {
                        conversation.set(t.logical_conversation_id.clone());
                    }
                    if read.get_untracked() != t.read {
                        read.set(t.read.clone());
                    }
                    let any = !t.pending.is_empty() || !t.decisions.is_empty();
                    if pending.get_untracked() != any {
                        pending.set(any)
                    }
                    let display = t.display_rows();
                    if messages_sig.with_untracked(|rows| rows != &display) {
                        messages_sig.set(display);
                    }
                    if has_older_sig.get_untracked() != t.has_older {
                        has_older_sig.set(t.has_older);
                    }
                    if next_before.with_untracked(|old| old != &t.next_before) {
                        next_before.set(t.next_before.clone());
                    }
                    let next_ph = t
                        .live_turn
                        .as_ref()
                        .and_then(|lt| lt.visible_placeholder_chars());
                    if placeholder_sig.get_untracked() != next_ph {
                        placeholder_sig.set(next_ph);
                    }
                    let turn = t.live_turn.as_ref().filter(|lt| !lt.finished);
                    let next_turn_id = turn.map(|t| t.turn_id.clone());
                    if conv_active_turn.with_untracked(|old| old != &next_turn_id) {
                        conv_active_turn.set(next_turn_id);
                    }
                    let next_active = t.is_turn_active();
                    if conv_active.get_untracked() != next_active {
                        conv_active.set(next_active);
                    }
                    let next_has_text = t.has_visible_streaming_text();
                    if conv_has_text.get_untracked() != next_has_text {
                        conv_has_text.set(next_has_text);
                    }
                    let next_brand = t.active_streaming_brand();
                    if conv_brand.with_untracked(|old| old != &next_brand) {
                        conv_brand.set(next_brand);
                    }
                    if notice.with_untracked(|old| old != &t.delivery) {
                        notice.set(t.delivery.clone());
                    }
                    if banner_sig.with_untracked(|old| old != &t.needs_you_banner) {
                        banner_sig.set(t.needs_you_banner.clone());
                    }
                });
            })
        });
    }
    let effective_runtime = thread
        .active_runtime
        .clone()
        .or_else(|| bot.active_runtime_binding.clone())
        .or_else(|| bot.profile.runtime_binding.clone());

    let on_load_older = {
        let cb = Rc::clone(&callbacks.on_load_older);
        Rc::new(move || cb(next_before.get_untracked()))
    };

    let locate_quote: Rc<dyn Fn(String)> = {
        let msgs = messages_sig;
        let lref = list_ref;
        let hl = highlighted_msg;
        Rc::new(move |target_id: String| {
            let idx = msgs.with_untracked(|rows| rows.iter().position(|m| m.id == target_id));
            if let Some(i) = idx
                && let Ok(idx_u32) = u32::try_from(i)
            {
                lref.scroll_to_index(
                    idx_u32,
                    percentage(0.35),
                    px(0.0),
                    !crate::ui::motion::reduced(),
                );
                hl.set(Some(target_id));
            }
        })
    };

    if let Some(target) = use_context::<super::navigation::Locate>() {
        let ws = bot.workspace_id.clone();
        let locate = locate_quote.clone();
        let mounted = Rc::new(std::cell::Cell::new(true));
        let retired = mounted.clone();
        cleanup(move || retired.set(false));
        effect(move || {
            if let Some((key, id)) = target.0.get()
                && key == ws
            {
                let jump = locate.clone();
                let mounted = mounted.clone();
                let ws = ws.clone();
                spawn(async move {
                    nsh_core::element::timer(std::time::Duration::from_millis(90)).await;
                    if mounted.get() && target.0.get_untracked() == Some((ws, id.clone())) {
                        jump(id);
                        target.0.set(None);
                    }
                });
            }
        });
    }
    let quote_owner = super::drafts::Resident::current(&bot.workspace_id);
    let row_callbacks = MessageRowCallbacks {
        on_retry_delivery: callbacks.on_retry_delivery.clone(),
        on_check_status: callbacks.on_check_status.clone(),
        on_retry_input: callbacks.on_retry_input.clone(),
        on_quote: Rc::new(move |q: QuoteReference| {
            if let Some(owner) = &quote_owner
                && !owner
                    .point()
                    .is_some_and(|point| owner.bridge.select_quote(point, &q))
            {
                return;
            }
            quote.set(Some(q));
            editor.focus();
        }),
        on_jump_message: Rc::clone(&locate_quote),
        on_open_link: Rc::clone(&callbacks.on_open_link),
        on_expand_canvas: callbacks.on_expand_canvas.clone(),
        cards: CardCallbacks {
            on_open_matter: Rc::clone(&callbacks.on_open_matter),
            on_answer_decision: Rc::clone(&callbacks.on_answer_decision),
            on_decide_approval: Rc::clone(&callbacks.on_decide_approval),
            on_act_handoff: Rc::clone(&callbacks.on_act_handoff),
            on_retry_turn: Rc::clone(&callbacks.on_retry_turn),
        },
    };

    let on_stop_cb = Rc::clone(&callbacks.on_stop_response);

    let composer = bot_composer_view(ComposerViewProps {
        theme,
        strings,
        workspace_id: bot.workspace_id.clone(),
        conversation_id: bot.effective_conversation_id(),
        bot_name: bot.display_name().to_owned(),
        draft,
        quote,
        attachments,
        prediction_from_core: prediction,
        generating: busy,
        editor,
        narrow_three_pane,
        access_level,
        git_overview,
        runtime_catalog,
        active_runtime: effective_runtime,
        runtime_popover_open,
        airspace,
        callbacks: ComposerCallbacks {
            on_send: Rc::clone(&callbacks.on_send_message),
            on_stop: Rc::new(move || on_stop_cb(active.get_untracked())),
            on_locate_quote: locate_quote.clone(),
            on_switch_runtime: Rc::clone(&callbacks.on_switch_runtime),
            on_set_access: Rc::clone(&callbacks.on_set_access),
            on_set_git_base: Rc::clone(&callbacks.on_set_git_base),
            on_request_prediction: Rc::clone(&callbacks.on_request_prediction),
            on_cancel_prediction: Rc::clone(&callbacks.on_cancel_prediction),
        },
    });

    let check = callbacks.on_check_status.clone();
    let zh = strings.locale.is_zh();
    let ws = bot.workspace_id.clone();
    use super::first_read::Phase;
    let phase = computed(move || {
        read.with(|r| {
            Phase::from_window(
                r,
                !messages_sig.with(|m| m.is_empty())
                    || (r.confirmed && (busy.get() || pending.get() || has_older_sig.get())),
            )
        })
        .for_selection(live)
    });
    let empty = computed(move || {
        phase.get() == Phase::Empty
            || (phase.get() == Phase::RefreshFailed
                && messages_sig.with(|m| m.is_empty())
                && !busy.get()
                && !pending.get()
                && !has_older_sig.get())
    });
    if crate::state::reads::tracing_enabled() {
        effect(move || {
            crate::state::reads::trace(match phase.get() {
                Phase::Waiting => "shell-waiting",
                Phase::Failed => "shell-failed",
                Phase::Empty => "shell-empty",
                Phase::Content => "shell-content",
                Phase::RefreshFailed => "shell-refresh-failed",
            })
        });
    }
    let alpha = super::motion::first_content(phase);
    let retry = callbacks.on_load_older.clone();
    let feedback =
        super::first_read::feedback(theme, zh, phase, 116., "conversation-retry", move || {
            let older = read.with_untracked(|r| r.older == crate::state::reads::Read::Failed);
            retry(if older {
                next_before.get_untracked()
            } else {
                None
            })
        });
    let dock_height = signal(140_f32);
    provide_context(message_list::DockHeight(dock_height));
    scrubber::viewport::Viewport::install(list_ref);
    let history_ws = bot.workspace_id.clone();
    let initially_unavailable = bot.history_unavailable();
    let history_unavailable = computed(move || {
        live.map_or(initially_unavailable, |f| {
            f.live.with(|s| {
                s.bots.iter().any(|row| row.workspace_id == history_ws && row.history_unavailable())
            })
        })
    });
    let bottom_dock = super::composer::dock_frame()
        .pt(px(super::surface_effects::DOCK_FADE))
        .style_with(move |s| {
            if empty.get() {
                s
            } else {
                s.absolute().bottom(px(0.))
            }
        })
        .flex_shrink_0()
        .child(
            super::composer::dock_column()
                .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                        // Measure only in-flow dock content. The fade and picker do not reserve space.
                        let h = b.size.height.0;
                        if h.is_finite() && h > 0. && dock_height.get_untracked() != h {
                            dock_height.set(h)
                        }
                    })
                .flex_col()
                .gap(px(8.0))
                .child(recovery::batch_entry(theme,strings.locale.is_zh()))
                .child(dynamic(move || {
                    let n = notice.get()?;
                    if inline_notice.get().is_some() {return None;}
                    let check = check.clone();
                    let ws = ws.clone();
                    use crate::state::delivery::Recovery;
                    use crate::ui::controls::secondary_button;
                    let p = theme.get().palette();
                    let unknown = n.unknown;
                    let mut row = view().flex_row().items_center().gap(px(8.));
                    if n.busy && !unknown {
                        row = row.child(
                            text(if zh { "正在核对…" } else { "Checking…" })
                                .text_color(p.graphite_soft),
                        );
                    } else if n.refresh {
                        row = row.child(secondary_button(
                            theme,
                            if unknown {
                                if zh { "重新读取" } else { "Refresh" }
                            } else if zh {
                                "检查状态"
                            } else {
                                "Check status"
                            },
                            None,
                            move || check(),
                        ));
                    }
                    if (!n.busy || unknown)
                        && let (Some(action), Some(dispatch)) = (
                            n.action.clone(),
                            use_context::<crate::ui::shell_wave4::SettingsDispatch>(),
                        )
                    {
                        let label = match action {
                            Recovery::Activate => {
                                if zh {
                                    "重新激活宿主"
                                } else {
                                    "Activate assistant"
                                }
                            }
                            Recovery::Retry => {
                                if zh {
                                    "重试投递"
                                } else {
                                    "Retry delivery"
                                }
                            }
                            Recovery::ConfirmSkip { .. } => unreachable!("separate confirmation"),
                            Recovery::Reconcile { .. } => {
                                if zh {
                                    "核对前序回合"
                                } else {
                                    "Verify turn"
                                }
                            }
                        };
                        if let Some(confirm) = n.confirmation.clone() {
                            use crate::ui::controls::{
                                PeerAsyncAction, PeerButtonVariant, async_button,
                            };
                            let lock = PeerAsyncAction::with_spinner_delay(180)
                                .with_lock_timeout(std::time::Duration::from_secs(10));
                            lock.sync_external_busy(n.busy, None);
                            let (id,send)=(ws.clone(),dispatch.clone());
                            row=row.child(async_button(theme,PeerButtonVariant::Primary,lock,
                                if zh {"确认跳过本句"} else {"Confirm skip"}.to_owned(),None,
                                move |_|(send.0)(crate::state::AppCommand::Recover(id.clone(),confirm.clone()))));
                        } else {
                            let button = move || {
                                (dispatch.0)(crate::state::AppCommand::Recover(
                                    ws.clone(),
                                    action.clone(),
                                ))
                            };
                            row = row.child(if unknown {
                                crate::ui::controls::primary_button(theme, label, None, button)
                            } else {
                                secondary_button(theme, label, None, button)
                            });
                        }
                    }
                    let message = text(n.reason.clone()).text_color(p.graphite_base);
                    let panel = view()
                        .test_id("delivery-banner")
                        .w_full()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(9.))
                        .rounded(px(crate::ui::theme::RADIUS_SHEET))
                        .bg(p.control_fill);
                    Some(if unknown {
                        panel
                            .flex_col()
                            .child(message)
                            .child(view().w_full().flex_row().justify_end().child(row))
                    } else {
                        panel
                            .flex_row()
                            .items_center()
                            .child(message.flex_1())
                            .child(row)
                    })
                }))
                .child(dynamic({
                    let locate_quote = Rc::clone(&locate_quote);
                    move || {
                        banner_sig.with(|opt| {
                            opt.as_ref().map(|banner| {
                                needs_you_bottom_bar(
                                    theme,
                                    strings,
                                    banner,
                                    Rc::clone(&locate_quote),
                                )
                            })
                        })
                    }
                }))
                .child(crate::ui::matter::reconcile::alert(
                    theme,
                    bot.workspace_id.clone(),
                    zh,
                ))
                .child(approvals::pending(
                    theme,
                    strings,
                    bot.workspace_id.clone(),
                    None,
                ))
                .child({
                    let show_zero_brain = computed(move || {
                        let Some(fields) = live else {
                            return false;
                        };
                        let has_entries = fields.directory.with(|d| !d.entries.is_empty());
                        if !has_entries {
                            return false;
                        }
                        let ready_ext = fields
                            .directory
                            .with(|d| d.entries.iter().any(|e| !e.is_builtin && e.admitted));
                        let ready_peer = fields.catalog.with(|c| {
                            c.engines
                                .iter()
                                .any(|e| e.kind.eq_ignore_ascii_case("peer") && !e.models.is_empty())
                        });
                        !(ready_ext || ready_peer)
                            && fields.live.with_untracked(|s| s.ready)
                    });
                    when(
                        move || show_zero_brain.get(),
                        move || {
                            let p = theme.get().palette();
                            let dispatch =
                                use_context::<crate::ui::shell_wave4::SettingsDispatch>();
                            view()
                                .test_id("conversation-zero-brain-pill")
                                .w_full()
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(crate::ui::theme::RADIUS_SHEET))
                                .border_curve(crate::ui::theme::CURVE)
                                .bg(p.paper_sunken)
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .child(
                                    text(if zh {
                                        "还未接入执行大脑，接入任意引擎或模型即可开始对话。"
                                    } else {
                                        "No execution brain connected yet. Connect an engine or model to start."
                                    })
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(crate::ui::theme::FONT_SIZE_META))
                                    .text_color(p.graphite_soft),
                                )
                                .child(
                                    crate::ui::controls::secondary_button(
                                        theme,
                                        if zh { "快速接入" } else { "Quick setup" },
                                        Some(crate::ui::icons::PeerIconName::Bolt),
                                        move || {
                                            if let Some(ref d) = dispatch {
                                                (d.0)(
                                                    crate::state::AppCommand::OpenOnboardingWizard {
                                                        return_mode:
                                                            crate::state::ShellViewMode::Main,
                                                    },
                                                );
                                            }
                                        },
                                    )
                                    .test_id("conversation-zero-brain-setup-btn"),
                                )
                                .into_element()
                        },
                    )
                })
                .child(when(
                    move || history_unavailable.get(),
                    move || {
                        text(if zh {
                            "这段历史未通过校验，原会话已保留。恢复前暂停发送。"
                        } else {
                            "History verification failed. Your conversation is preserved. Sending is paused."
                        })
                        .text_size(px(13.))
                        .text_color(theme.get().palette().graphite_soft)
                    },
                ))
                .child(composer),
        );

    view()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .on_key_down(move |ev: &KeyEvent| {
            if !ev.is_composing
                && (ev.modifiers.cmd || ev.modifiers.ctrl)
                && ev.key.eq_ignore_ascii_case("f")
            {
                search.show(false);
            }
        })
        .child(super::ambient::stage(
            theme,
            match &bot.profile.avatar {
                Some(crate::rpc::BotAvatarModel::Generated { color, .. }) if color.len() == 7 => {
                    color
                }
                _ => {
                    use crate::rpc::types::BotPresentation;
                    bot.avatar_spec().theme.color_key()
                }
            },
            empty,
            busy,
        ))
        .style_with(move |s| {
            if empty.get() {
                s.justify_center().pt(px(48.))
            } else {
                s
            }
        })
        .child({
            use crate::rpc::types::BotPresentation;
            let welcome_bot = bot.clone();
            when(
                move || empty.get(),
                move || {
                    let bot = &welcome_bot;
                    let p = theme.get().palette();
                    view()
                        .items_center()
                        .flex_col()
                        .gap(px(14.))
                        .pb(px(8.))
                        .child(
                            crate::ui::surface_effects::island(theme.get(), 52.)
                                .w(px(104.))
                                .h(px(104.))
                                .items_center()
                                .justify_center()
                                .child(
                                    crate::ui::cat_avatar::welcome_cat(
                                        bot.avatar_spec(),
                                        theme.get().is_dark(),
                                        80.,
                                    )
                                    .rounded(px(40.))
                                    .overflow_hidden(),
                                ),
                        )
                        .child(
                            text(if zh {
                                "今天想一起推进什么？"
                            } else {
                                "What shall we work on today?"
                            })
                            .text_size(px(24.))
                            .text_color(p.graphite_base),
                        )
                        .child(
                            view()
                                .rounded(px(crate::ui::theme::RADIUS_POPOVER))
                                .bg(p.control_fill)
                                .px(px(12.))
                                .py(px(5.))
                                .child(
                                    text(bot.display_name().to_owned())
                                        .text_size(px(12.))
                                        .text_color(p.graphite_soft),
                                ),
                        )
                        .into_element()
                },
            )
        })
        .child(
            virtualized_message_list(
                theme,
                bot.workspace_id.clone(),
                strings,
                bot.display_name().to_owned(),
                messages_sig,
                busy,
                show_processing,
                processing_brand,
                has_older_sig,
                placeholder_sig,
                highlighted_msg,
                list_ref,
                airspace,
                on_load_older,
                row_callbacks,
            )
            .bind_opacity(&alpha)
            .style_with(move |s| if empty.get() { s.hidden() } else { s }),
        )
        .child(feedback)
        .when(floating_header, |v| {
            v.child(when(
                move || !empty.get(),
                move || super::surface_effects::header_guard(theme.get()),
            ))
            .child(when(
                move || !empty.get(),
                move || super::surface_effects::header_fade(theme.get()),
            ))
        })
        .child(scrubber::scrubber_overlay(
            theme,
            strings,
            messages_sig,
            list_ref,
            highlighted_msg,
            search,
        ))
        .child(bottom_dock)
}

/// Builds a synthetic 10,000-message conversation slice used by the O(1) virtualized
/// list performance & `Headless::work_counts()` test gate.
#[cfg(test)]
pub fn synthetic_10k_messages(count: usize) -> Vec<crate::rpc::ConversationMessage> {
    (0..count)
        .map(|i| crate::rpc::ConversationMessage {
            id: format!("m-{i:05}"),
            turn_id: Some(format!("t-{i:05}")),
            input_id: None,
            role: if i % 2 == 0 {
                crate::rpc::ConversationRole::User
            } else {
                crate::rpc::ConversationRole::Assistant
            },
            content: format!("第 {i} 条对话记录：校验万级消息虚拟列表增量渲染性能。"),
            timestamp_label: format!("{:02}:{:02}", (i / 60) % 24, i % 60),
            time_divider: (i % 500 == 0).then(|| format!("分段 #{i}")),
            ..crate::rpc::ConversationMessage::default()
        })
        .collect()
}
