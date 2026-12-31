//! Unified `排队消息` anti-reordering tray mounted directly above the composer
//! dock card for both `MainChat` and `TaskWorkspaceView` (`MatterRun` /
//! `StandaloneWorker`).
//!
//! 1:1 visual & interaction alignment:
//! - Header (~32pt, clickable collapse/expand): `排队消息` + rounded count pill `N`
//!   + muted caption `智能体完成工作后发送` + right collapse/expand chevron SVG.
//! - Each queued row (~38pt, zero horizontal dividers, subtle hover surface):
//!   left `28×28pt` `RADIUS_SM` (6pt) thumbnail preview (real image thumbnail or
//!   file icon box; `+N` micro badge when multiple attachments) + single-line
//!   truncated message text; right three `28×28pt` SVG icon buttons (`ArrowRight`
//!   Send Now, `Pencil` Edit / withdraw to draft, `Trash` Delete).
//! - Native OS material: zero hairline borders, zero blue fills, zero Unicode icon
//!   glyphs, fine-grained reactive subscription that never remounts `Composer` or
//!   `ScrollView`.

#![forbid(unsafe_code)]

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
mod bound;

use std::{rc::Rc, sync::Arc};

use nsh_core::{
    element::{View, image},
    geometry::px,
    prelude::*,
};
use peer_contract::worker_delivery::{
    QueueDrainPolicyWire, QueuedAttachmentMeta, QueuedMessageItem, WorkerDeliveryEngineKind,
    WorkerQueueActionKind,
};

use crate::{
    state::{
        RuntimeBridge,
        worker_queue::{
            LocalAction, QueueTargetKey, WorkerQueueTick,
        },
    },
    ui::{
        controls::{NoticeBus, peer_pressable},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            CURVE, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP,
            RADIUS_PANEL, RADIUS_PILL, RADIUS_ROW, RADIUS_SM,
        },
    },
};

/// A signal belongs to one mounted editor. A disposed signal cannot authorize
/// a callback, even if a later mount has the same target and text.
#[derive(Clone, Copy)]
pub(crate) struct EditorGuard {
    revision: Signal<u64>,
    selected: Signal<bool>,
}

impl EditorGuard {
    pub(crate) fn new() -> Self {
        Self { revision: signal(0), selected: signal(false) }
    }

    pub(crate) fn changed(self) {
        self.revision.update(|v| *v = v.wrapping_add(1));
    }

    // NSH does not emit a selection event when the controlled value is
    // cleared by a receipt. Retire that caret only with the exact draft.
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    pub(super) fn cleared_after_receipt(self) {
        self.selected.set(false);
        self.changed();
    }

    pub(crate) fn selection(self, sel: &nsh_core::element::Selection) {
        self.selected.set(sel.start != 0 || sel.end != 0);
        self.changed();
    }

    pub(crate) fn track(self, field: nsh_core::element::Input) -> nsh_core::element::Input {
        field.on_focus(move || self.changed())
            .on_blur(move || self.changed())
            .on_selection_change(move |s: &nsh_core::element::Selection| self.selection(s))
    }
}

#[derive(Clone)]
pub(crate) struct QueueStripCallbacks {
    pub editor: String,
    pub guard: EditorGuard,
    pub accept: Rc<dyn Fn(TrayDraft<'_>) -> bool>,
}

pub(crate) struct TrayDraft<'a> {
    pub text: &'a str,
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    pub original: Option<(
        &'a peer_contract::worker_delivery::MainChatOriginal,
        Option<&'a crate::state::send_check::ClickSource>,
    )>,
    // None for a never-submitted local text row. A delivery transfer
    // checks and applies the entire ordered draft, including image-only.
    pub files: Option<Vec<crate::rpc::ComposerAttachmentPayload>>,
    pub apply: bool,
}

impl TrayDraft<'_> {
    pub(super) fn install(self, text: Signal<String>, attachments: Signal<Vec<crate::rpc::ComposerAttachmentPayload>>) -> bool {
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        if self.original.is_some() {
            return false;
        }
        let Some(files) = self.files else {
            return self.apply && text.try_set(self.text.to_owned());
        };
        if text.try_get().is_none_or(|v| !v.is_empty())
            || attachments.try_get().is_none_or(|v| !v.is_empty())
            || crate::state::drafts::needs_staging(&files)
        {
            return false;
        }
        if self.apply {
            batch(|| {
                attachments.set(files);
                text.set(self.text.to_owned());
            });
        }
        true
    }
}

impl QueueStripCallbacks {
    fn apply(
        &self,
        bridge: &RuntimeBridge,
        target: &QueueTargetKey,
        row: &QueuedMessageItem,
        revision: u64,
        delete: bool,
    ) -> bool {
        if self.guard.revision.try_get() != Some(revision)
            || (!delete && self.guard.selected.try_get() != Some(false))
        {
            return false;
        }
        let restore = |text: &str| {
            (self.accept)(TrayDraft {
                text,
                files: None,
                apply: true,
                #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                original: None,
            })
        };
        let action = if delete {
            LocalAction::Delete
        } else {
            LocalAction::Withdraw(&restore)
        };
        let mut done = false;
        batch(|| {
            done = bridge.take_local_row(target, &self.editor, row, action);
        });
        done
    }
}

/// The receipt proves non-admission. The current queue can explain which
/// action is available, but cannot itself prove that an input was refused.
pub(super) fn refused_send_hint(
    bridge: &RuntimeBridge,
    key: &QueueTargetKey,
    zh: bool,
) -> &'static str {
    let state = bridge.worker_queues.get(key);
    if state.is_paused() && state.queued_count().is_some_and(|n| n > 0) {
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        if bridge.tray_frame(key, &state).is_some_and(|frame| {
            frame.offers(
                bridge,
                peer_contract::delivery_receipt::TrayAction::ResumeQueue,
            )
        }) {
            return if zh {
                "队列已暂停。“继续发送”只发送排队消息，完成后请再发送草稿。"
            } else {
                " Queue paused. Resume only sends queued messages. Send this draft afterwards."
            };
        }
        return if zh {
            "队列已暂停，请先处理排队消息再发送。"
        } else {
            " Queue paused. Resolve the queued messages first."
        };
    }
    if zh {
        "请在会话空闲后重新发送。"
    } else {
        " Send it again when the conversation is idle."
    }
}

/// Renders the fine-grained reactive `排队消息` tray slot directly above the composer
/// input card. Collapses to 0 height when the queue is empty so no empty placeholder
/// frame ever appears.
pub(crate) fn queue_strip_slot(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    target_key: QueueTargetKey,
    callbacks: QueueStripCallbacks,
) -> View {
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let tick = use_context::<WorkerQueueTick>()
        .map(|t| t.0)
        .unwrap_or_else(|| signal(0));
    let notice_bus = use_context::<NoticeBus>();
    let collapsed = signal(false);
    let blocked = signal(false);
    let interrupt_confirm_id: Signal<Option<String>> = signal(None);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let controls = bound::Controls::mount(&bridge, &target_key, &callbacks, blocked, strings.locale.is_zh());

    // Main-chat refresh follows the main subscription. A worker editor can
    // stay mounted across a reconnect or access refresh. Re-read once per
    // current source, without polling on every streamed message or redraw.
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let worker = use_context::<crate::ui::runtime_fields::RuntimeFields>().filter(|_| {
        target_key.target_kind != peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat
    });
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    if let Some(fields) = worker {
        let runtime = bridge.clone();
        let key = target_key.clone();
        watch_worker_source(fields.live, key.workspace_id.clone(), move || {
            runtime.hydrate_worker_queue(key.clone());
        });
    } else {
        bridge.hydrate_worker_queue(target_key.clone());
    }
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    bridge.hydrate_worker_queue(target_key.clone());

    let bridge_read = Arc::clone(&bridge);
    let key_read = target_key.clone();
    let state = computed(move || {
        let _ = tick.get();
        bridge_read.worker_queues.get(&key_read)
    });

    view()
        .w_full()
        .flex_shrink_0()
        .test_id("queued-messages-slot")
        .child(dynamic(move || {
            let st = state.get();
            #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
            let bound = controls.as_ref().and_then(|c| {
                let _ = tick.get();
                bridge.has_rpc_client().then(|| c.render(&st))
            });
            if st.items.is_empty() {
                #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                if let Some(line) = bound.as_ref().and_then(|b| b.status(theme)) {
                    return line;
                }
                return view();
            }
            let p = theme.get().palette();
            let zh = strings.locale.is_zh();
            let count = st.queued_count();
            let claimed = st
                .items
                .iter()
                .filter(|item| item.status == "claimed")
                .count();
            let unconfirmed =
                st.drain_pause_reason.as_deref() == Some("worker_delivery_unconfirmed");
            let is_collapsed = collapsed.get();
            let is_paused = st.is_paused();
            let header_title = if zh {
                "排队消息"
            } else {
                "Queued messages"
            };
            let header_subtitle = match st.drain_policy {
                QueueDrainPolicyWire::PausedAfterStop => {
                    if zh {
                        "已停止 · 排队消息已暂停"
                    } else {
                        "Stopped · queue paused"
                    }
                }
                QueueDrainPolicyWire::PausedAfterFailure => {
                    if zh {
                        "已暂停，消息已保留"
                    } else {
                        "Queue paused · messages kept"
                    }
                }
                QueueDrainPolicyWire::Auto => {
                    if zh {
                        "智能体完成工作后发送"
                    } else {
                        "Sent after the agent finishes"
                    }
                }
            };
            let count_text = match (count, zh) {
                (Some(n), true) => format!("现在 {} 条", n + claimed),
                (Some(n), false) => format!("{} now", n + claimed),
                (None, true) => "数量待核对".into(),
                (None, false) => "Count unknown".into(),
            };
            let view_only = bridge.has_rpc_client();
            #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
            let view_only = view_only && bound.as_ref().is_none_or(|b| !b.enabled());
            let header_subtitle = if st.needs_refresh {
                if zh {
                    "正在等待完整队列"
                } else {
                    "Waiting for the full queue"
                }
            } else if unconfirmed {
                if zh {
                    "上次未确认启动，已保留原文"
                } else {
                    "Start unconfirmed · original kept"
                }
            } else if is_paused {
                header_subtitle
            } else if claimed > 0 {
                if zh {
                    "等待接收"
                } else {
                    "Awaiting pickup"
                }
            } else if view_only {
                if zh { "当前版本仅支持查看" } else { "View only in this version" }
            } else { header_subtitle };

            let toggle_btn = peer_pressable(
                theme,
                if zh {
                    "展开或收起排队消息"
                } else {
                    "Toggle queued messages"
                },
                move || collapsed.update(|v| *v = !*v),
            )
            .test_id("queued-messages-header")
            .flex_1()
            .min_w_0()
            .h(px(32.0))
            .pl(px(12.0))
            .pr(px(8.0))
            .rounded(px(RADIUS_ROW))
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .hover(move |s| s.bg(p.paper_hover))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        text(header_title)
                            .text_size(px(FONT_SIZE_BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base)
                            .whitespace_nowrap(),
                    )
                    .child(
                        view()
                            .test_id("queued-messages-count")
                            .min_w(px(20.0))
                            .h(px(18.0))
                            .px(px(6.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(p.control_fill)
                            .items_center()
                            .justify_center()
                            .child(
                                text(count_text)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.graphite_soft)
                                    .whitespace_nowrap(),
                            ),
                    )
                    .child(
                        text(header_subtitle)
                            .flex_1()
                            .min_w_0()
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_mute)
                            .truncate(),
                    ),
            )
            .child(peer_icon(
                if is_collapsed {
                    PeerIconName::ChevronUp
                } else {
                    PeerIconName::ChevronDown
                },
                14.0,
                p.graphite_mute,
            ));

            let mut header = view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(toggle_btn);

            if !unconfirmed
                && st.slot_phase
                    == peer_contract::worker_delivery::ExecutionSlotPhaseWire::RecoveryBlocked
            {
                header = header.child(
                    text(if zh { "待核对" } else { "Check delivery" })
                        .text_size(px(12.))
                        .text_color(p.graphite_mute),
                );
            } else if is_paused && !unconfirmed && !st.needs_refresh && !bridge.has_rpc_client() {
                let key_resume = target_key.clone();
                let b_resume = Arc::clone(&bridge);
                let bus_resume = notice_bus;
                let resume_label = if zh { "继续发送" } else { "Resume" };
                header = header.child(
                    peer_pressable(theme, resume_label, move || {
                        b_resume.dispatch_queue_action(
                            key_resume.clone(),
                            WorkerQueueActionKind::ResumeQueue,
                            None,
                            None,
                            None,
                            move |resp| {
                                if let Some(bus) = bus_resume
                                    && !resp.is_some_and(|r| r.ok)
                                {
                                    bus.warning(
                                        if zh {
                                            "暂未能恢复发送，请稍后重试"
                                        } else {
                                            "Could not resume queued messages"
                                        },
                                        None,
                                    );
                                }
                            },
                        );
                    })
                    .test_id("queued-messages-resume")
                    .flex_shrink_0()
                    .h(px(24.0))
                    .px(px(9.0))
                    .mr(px(6.0))
                    .rounded(px(RADIUS_CHIP))
                    .bg(p.control_fill)
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .hover(move |s| s.bg(p.control_hover))
                    .active(move |s| s.bg(p.control_active))
                    .child(peer_icon(PeerIconName::Play, 10.5, p.graphite_base))
                    .child(
                        text(resume_label)
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.graphite_base)
                            .whitespace_nowrap(),
                    ),
                );
            }

            #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
            if let Some(button) = bound.as_ref().and_then(|b| b.resume(theme,st.items.first()?)) {
                header = header.child(button);
            }
            let mut card = crate::ui::surface_effects::island(theme.get(), RADIUS_PANEL)
                .test_id("queued-messages-tray")
                .w_full()
                .mb(px(6.0))
                .py(px(4.0))
                .px(px(4.0))
                .flex_col()
                .gap(px(2.0))
                .child(header);

            #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
            if let Some(line) = bound.as_ref().and_then(|b| b.status(theme)) {
                card = card.child(line);
            }
            if st.drain_policy == QueueDrainPolicyWire::PausedAfterFailure
                && !st.needs_refresh
                && let Some(message) = missing_material(st.drain_pause_reason.as_deref(), zh)
            {
                card = card.child(
                    view().w_full().px(px(12.)).py(px(4.)).child(
                        text(message)
                            .test_id("queue-missing-material")
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                    ),
                );
            }
            if blocked.get() {
                card = card.child(
                    text(if zh {
                        "未更改消息。请核对队列和当前草稿。"
                    } else {
                        "No changes made. Check the queue and your draft."
                    })
                    .test_id("queue-draft-blocked")
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                );
            }
            if !is_collapsed {
                let mut list = view().w_full().flex_col().gap(px(2.0));
                for (idx, item) in st.items.iter().enumerate() {
                    list = list.child(queued_message_row(
                        theme,
                        zh,
                        idx,
                        item.clone(),
                        unconfirmed,
                        &target_key,
                        Arc::clone(&bridge),
                        notice_bus,
                        interrupt_confirm_id,
                        callbacks.clone(),
                        blocked,
                        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                        bound.as_ref(),
                    ));
                }
                card = card.child(list);
            }

            card
        }))
}

#[cfg(any(test, any(feature = "local-acceptance", feature = "local-daily")))]
fn watch_worker_source(
    live: Signal<crate::state::RuntimeSnapshot>,
    workspace: String,
    read: impl Fn() + 'static,
) {
    let source = computed(move || live.with(|s| s.capture_input_source(&workspace)));
    effect(move || {
        if source.get().is_some() {
            read();
        }
    });
}

#[cfg(test)]
mod continuation;
#[cfg(test)]
mod reconnect;

fn missing_material(code: Option<&str>, zh: bool) -> Option<&'static str> {
    use peer_contract::delivery_receipt::{
        FOLDER_UNAVAILABLE, QUEUE_ATTACHMENT_UNAVAILABLE, QUEUE_QUOTE_UNAVAILABLE,
    };
    Some(match (code?, zh) {
        (QUEUE_QUOTE_UNAVAILABLE, true) => "引用不可用。请编辑消息，重新选择引用。",
        (QUEUE_QUOTE_UNAVAILABLE, false) => {
            "Quote unavailable. Edit the message to select it again."
        }
        (FOLDER_UNAVAILABLE, true) => "文件夹不可用。请编辑消息，重新选择文件夹。",
        (FOLDER_UNAVAILABLE, false) => "Folder unavailable. Edit the message to select it again.",
        (QUEUE_ATTACHMENT_UNAVAILABLE, true) => "附件原件不可用。请编辑消息，重新选择附件。",
        (QUEUE_ATTACHMENT_UNAVAILABLE, false) => {
            "Attachment unavailable. Edit the message to reselect it."
        }
        _ => return None,
    })
}

fn readonly_row(idx: usize, left: View) -> View {
    view()
        .test_id(&format!("queued-row-{idx}"))
        .w_full()
        .min_w_0()
        .h(px(38.0))
        .px(px(12.0))
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(left.overflow_hidden())
}

#[allow(clippy::too_many_arguments)]
fn queued_message_row(
    theme: Signal<FrostTheme>,
    zh: bool,
    idx: usize,
    item: QueuedMessageItem,
    unconfirmed: bool,
    target_key: &QueueTargetKey,
    bridge: Arc<RuntimeBridge>,
    notice_bus: Option<NoticeBus>,
    interrupt_confirm_id: Signal<Option<String>>,
    callbacks: QueueStripCallbacks,
    blocked: Signal<bool>,
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    bound: Option<&bound::Rendered>,
) -> View {
    let p = theme.get().palette();
    let preview = if item.preview_text.trim().is_empty() {
        if item.attachment_count > 0 {
            if zh { "[图片]" } else { "[Image]" }.to_owned()
        } else {
            String::new()
        }
    } else {
        item.preview_text.clone()
    };

    let preview = if item
        .main_original
        .as_ref()
        .is_some_and(|o| !o.quote_refs.is_empty())
    {
        if zh {
            format!("引用回复 · {preview}")
        } else {
            format!("Reply · {preview}")
        }
    } else {
        preview
    };

    let mut left = view()
        .flex_1()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(10.0));

    if let Some(first_att) = item.attachments.first() {
        left = left.child(queued_attachment_thumbnail(
            theme,
            first_att,
            item.attachment_count,
        ));
    } else if item.attachment_count > 0 {
        left = left.child(queued_attachment_placeholder(theme, item.attachment_count));
    }

    left = left.child(
        text(preview)
            .test_id(&format!("queued-row-{idx}-preview"))
            .min_w_0()
            .text_size(px(13.5))
            .text_color(p.graphite_base)
            .truncate()
            .flex_1(),
    );

    if item.status == "claimed" || (item.version == 0 && bridge.has_rpc_client()) {
        let label = match (unconfirmed || item.version == 0, zh) {
            (true, true) => "待核对",
            (true, false) => "Check delivery",
            (false, true) => "准备中",
            (false, false) => "Preparing",
        };
        return readonly_row(idx, left).child(
            text(label)
                .test_id(&format!("queued-row-{idx}-status"))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(p.graphite_mute),
        );
    }
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    if let Some(bound) = bound {
        return bound.row(theme, idx, &item, left);
    }
    // The legacy wire cannot identify a frozen batch or a durable
    // withdraw hand-off. Keep the original row without exposing those actions.
    if bridge.has_rpc_client() || item.version != 0 || item.status != "queued" {
        return readonly_row(idx, left);
    }
    let can_live = item.can_steer_live
        && matches!(
            item.engine_kind,
            WorkerDeliveryEngineKind::Peer | WorkerDeliveryEngineKind::Codex
        );

    // Action 1: `→` Send Now (ArrowRight SVG)
    let send_now_id = format!("queued-row-{idx}-send-now");
    let send_now_btn = {
        let key = target_key.clone();
        let b = Arc::clone(&bridge);
        let qid = item.queue_id.clone();
        let ver = item.version;
        let label = if zh {
            if can_live {
                "立即发送"
            } else {
                "置顶优先发送"
            }
        } else if can_live {
            "Send now"
        } else {
            "Prioritize next"
        };
        peer_pressable(theme, label, move || {
            // Only Core can steer. Calling the ordinary send callback here
            // would dispatch the same user intent a second time.
            let promoted = qid.clone();
            let bus = notice_bus;
            b.dispatch_queue_action(
                key.clone(),
                WorkerQueueActionKind::SendNow,
                Some(qid.clone()),
                Some(ver),
                Some(false),
                move |resp| {
                    if let Some(bus) = bus
                        && let Some(r) = resp
                    {
                        if r.status == "already_dispatched" {
                            bus.info(if zh {
                                "该消息刚开始执行"
                            } else {
                                "This message just started running"
                            });
                        } else if r.ok && !can_live && r.status == "applied"
                            && r.state_revision.is_some_and(|rev| rev > 0)
                        {
                            interrupt_confirm_id.set(Some(promoted));
                            bus.warning(
                                if zh {
                                    "当前引擎不支持打断在途工具，已置顶本轮结束后优先发送"
                                } else {
                                    "Pinned to send first as soon as this turn finishes"
                                },
                                None,
                            );
                        }
                    }
                },
            );
        })
        .test_id(&send_now_id)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(RADIUS_CHIP))
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(p.control_hover))
        .active(move |s| s.bg(p.control_active))
        .child(peer_icon(PeerIconName::ArrowRight, 15.0, p.graphite_soft))
    };

    // Secondary explicit interrupt confirmation chip for Claude Code / ACP (never kills in-flight tools silently)
    let interrupt_chip = {
        let key = target_key.clone();
        let b = Arc::clone(&bridge);
        let qid = item.queue_id.clone();
        let ver = item.version;
        let interrupt_id = format!("queued-row-{idx}-interrupt-now");
        let label = if zh {
            "中断当前并立即发"
        } else {
            "Interrupt & send"
        };
        let qid_check = qid.clone();
        when(
            move || {
                !can_live
                    && interrupt_confirm_id.with(|id| id.as_deref() == Some(qid_check.as_str()))
            },
            move || {
                let key = key.clone();
                let b = Arc::clone(&b);
                let qid = qid.clone();
                peer_pressable(theme, label, move || {
                    interrupt_confirm_id.set(None);
                    b.dispatch_queue_action(
                        key.clone(),
                        WorkerQueueActionKind::SendNow,
                        Some(qid.clone()),
                        Some(ver),
                        Some(true),
                        |_| {},
                    );
                })
                .test_id(&interrupt_id)
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(RADIUS_CHIP))
                .bg(p.control_fill)
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(p.control_hover))
                .child(
                    text(label)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base)
                        .whitespace_nowrap(),
                )
                .into_element()
            },
        )
    };

    // Action 2: `✎` Edit / Withdraw back to composer draft (Pencil SVG)
    let edit_id = format!("queued-row-{idx}-edit");
    let edit_btn = {
        let key = target_key.clone();
        let b = Arc::clone(&bridge);
        let row = item.clone();
        let editor = callbacks.clone();
        let revision = editor.guard.revision.get();
        let label = if zh { "编辑" } else { "Edit" };
        peer_pressable(theme, label, move || {
            if blocked.try_get().is_some() {
                blocked.set(!editor.apply(&b, &key, &row, revision, false));
            }
        })
        .test_id(&edit_id)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(RADIUS_CHIP))
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(p.control_hover))
        .active(move |s| s.bg(p.control_active))
        .child(peer_icon(PeerIconName::Pencil, 14.0, p.graphite_soft))
    };

    // Action 3: `🗑` Delete (Trash SVG)
    let delete_id = format!("queued-row-{idx}-delete");
    let delete_btn = {
        let key = target_key.clone();
        let b = Arc::clone(&bridge);
        let revision = callbacks.guard.revision.get();
        let label = if zh { "删除" } else { "Delete" };
        peer_pressable(theme, label, move || {
            if blocked.try_get().is_some() {
                blocked.set(!callbacks.apply(&b, &key, &item, revision, true));
            }
        })
        .test_id(&delete_id)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(RADIUS_CHIP))
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(p.control_hover))
        .active(move |s| s.bg(p.control_active))
        .child(peer_icon(PeerIconName::Trash, 14.0, p.graphite_soft))
    };

    let row_id = format!("queued-row-{idx}");
    view()
        .test_id(&row_id)
        .w_full()
        .h(px(38.0))
        .px(px(12.0))
        .rounded(px(RADIUS_ROW))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .hover(move |s| s.bg(p.paper_hover))
        .child(left)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .flex_shrink_0()
                .child(interrupt_chip)
                .child(send_now_btn)
                .child(edit_btn)
                .child(delete_btn),
        )
}

fn queued_attachment_thumbnail(
    theme: Signal<FrostTheme>,
    att: &QueuedAttachmentMeta,
    total_count: u32,
) -> View {
    let p = theme.get().palette();
    let mut box_view = view()
        .test_id("queued-row-thumb")
        .relative()
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(RADIUS_SM))
        .border_curve(CURVE)
        .overflow_hidden()
        .flex_shrink_0()
        .bg(p.paper_sunken)
        .items_center()
        .justify_center();

    if att.kind == "image"
        && let Some(url) = att
            .data_url
            .as_deref()
            .filter(|s| s.starts_with("data:image/"))
    {
        box_view = box_view.child(
            image(url.to_owned())
                .w_full()
                .h_full()
                .object_fit(nsh_core::ResizeMode::Cover),
        );
    } else {
        let icon = match att.kind.as_str() {
            "image" => PeerIconName::Image,
            "folder" => PeerIconName::Folder,
            _ => PeerIconName::FileText,
        };
        box_view = box_view.child(peer_icon(icon, 14.0, p.graphite_soft));
    }

    if total_count > 1 {
        let extra = format!("+{}", total_count - 1);
        box_view = box_view.child(
            view()
                .absolute()
                .right(px(1.0))
                .bottom(px(1.0))
                .px(px(3.0))
                .rounded(px(RADIUS_SM))
                .bg(p.keycap_bg)
                .child(
                    text(extra)
                        .text_size(px(9.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.keycap_fg),
                ),
        );
    }

    box_view
}

fn queued_attachment_placeholder(theme: Signal<FrostTheme>, total_count: u32) -> View {
    let p = theme.get().palette();
    let mut box_view = view()
        .test_id("queued-row-thumb")
        .relative()
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(RADIUS_SM))
        .border_curve(CURVE)
        .overflow_hidden()
        .flex_shrink_0()
        .bg(p.paper_sunken)
        .items_center()
        .justify_center()
        .child(peer_icon(PeerIconName::Image, 14.0, p.graphite_soft));
    if total_count > 1 {
        box_view = box_view.child(
            view()
                .absolute()
                .right(px(1.0))
                .bottom(px(1.0))
                .px(px(3.0))
                .rounded(px(RADIUS_SM))
                .bg(p.keycap_bg)
                .child(
                    text(format!("+{}", total_count - 1))
                        .text_size(px(9.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.keycap_fg),
                ),
        );
    }
    box_view
}

#[cfg(test)]
mod draftguard {
    use super::*;
    use std::sync::Mutex;

    static ROOT: Mutex<Option<Arc<RuntimeBridge>>> = Mutex::new(None);

    #[component]
    fn FrozenEdit() -> impl IntoElement {
        let bridge = ROOT.lock().unwrap().take().unwrap();
        let key = QueueTargetKey::main_chat("w", "L");
        let row = bridge.worker_queues.get(&key).items.remove(0);
        let guard = EditorGuard::new();
        let blocked = signal(false);
        let theme = signal(FrostTheme::Paper);
        let first = guard.revision.get_untracked();
        let entered = signal(0u32);
        let left = signal(false);
        let editor = nsh_core::element::input()
            .test_id("frozen-editor")
            .on_focus(move || {
                entered.update(|n| *n += 1);
                guard.changed();
            })
            .on_blur(move || {
                left.set(true);
                guard.changed();
            })
            .on_selection_change(move |s: &nsh_core::element::Selection| guard.selection(s))
            .on_change(move |_: &str| guard.changed());
        view().w_full().flex_col()
            .child(editor)
            .child(nsh_core::element::input().test_id("other-editor"))
            .child(queued_message_row(
                theme,
                true,
                0,
                row,
                false,
                &key,
                bridge,
                None,
                signal(None),
                QueueStripCallbacks {
                    editor: "L".into(), guard,
                    accept: Rc::new(|_| panic!("old editor was used")),
                },
                blocked,
                #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
                None,
            ))
            .child(text(move || {
                if blocked.get() && guard.revision.get() != first {
                    "stale edit stopped"
                } else if entered.get() >= 2 && left.get() {
                    "editor reentered"
                } else if left.get() {
                    "editor blurred"
                } else if entered.get() == 1 {
                    "editor entered"
                } else {
                    "initial"
                }
            }))
    }

    #[test]
    fn guard744_focus_aba_rejects_frozen_callback() {
        let b = RuntimeBridge::new_isolated();
        b.update_snapshot(|s| {
            let mut bot = crate::rpc::BotListItem {
                workspace_id: "w".into(), logical_conversation_id: "L".into(),
                ..Default::default()
            };
            bot.profile.registration_id = Some("r".into());
            s.bots.push(bot);
            s.access_revisions.insert("w".into(), 1);
            s.access_policies.insert("w".into(), crate::rpc::WorkspaceAccessLevel::FullAccess);
        });
        let k = QueueTargetKey::main_chat("w", "L");
        b.seed_unsent_draft(&k, "L", "original", vec![]);
        let before = b.worker_queues.get(&k);
        *ROOT.lock().unwrap() = Some(b.clone());
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<FrozenEdit>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.viewport = nsh_core::geometry::Size::new(px(850.), px(420.));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.first_render().unwrap();
        app.wait_for("id:queued-row-0-edit").unwrap();
        // Empty typing steps move Input focus without dispatching character edits.
        app.type_text("id:frozen-editor", "").unwrap();
        app.wait_for("editor entered").unwrap();
        app.type_text("id:other-editor", "").unwrap();
        app.wait_for("editor blurred").unwrap();
        app.type_text("id:frozen-editor", "").unwrap();
        app.wait_for("editor reentered").unwrap();
        app.press("id:queued-row-0-edit").unwrap();
        app.wait_for("stale edit stopped").unwrap();
        assert_eq!(b.worker_queues.get(&k), before);
        assert_eq!(app.screen().input_text("id:frozen-editor").unwrap(), Some(""));
    }
}
