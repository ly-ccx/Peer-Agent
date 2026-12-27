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
            QueueTargetKey, WorkerQueueTick, merge_restored_draft, queued_meta_to_payload,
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

#[derive(Clone)]
pub struct QueueStripCallbacks {
    /// Restore withdrawn text and attachments back into the composer draft and focus it.
    pub on_restore_to_draft: Rc<dyn Fn(String, Vec<crate::rpc::ComposerAttachmentPayload>)>,
}

/// Renders the fine-grained reactive `排队消息` tray slot directly above the composer
/// input card. Collapses to 0 height when the queue is empty so no empty placeholder
/// frame ever appears.
pub fn queue_strip_slot(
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
    let interrupt_confirm_id: Signal<Option<String>> = signal(None);

    // Hydrate once on mount from Core persistent queue so switches/restarts retain queued items.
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
            if st.items.is_empty() {
                return view();
            }
            let p = theme.get().palette();
            let zh = strings.locale.is_zh();
            let count = st.queued_count();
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
                        "Previous turn failed · queue paused"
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
                (Some(n), true) => format!("现在 {n} 条"),
                (Some(n), false) => format!("{n} now"),
                (None, true) => "数量待核对".into(),
                (None, false) => "Count unknown".into(),
            };
            let header_subtitle = if st.needs_refresh {
                if zh { "正在等待完整队列" } else { "Waiting for the full queue" }
            } else if bridge.has_rpc_client() {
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

            if st.slot_phase
                == peer_contract::worker_delivery::ExecutionSlotPhaseWire::RecoveryBlocked
            {
                header = header.child(
                    text(if zh { "待核对" } else { "Check delivery" })
                        .text_size(px(12.))
                        .text_color(p.graphite_mute),
                );
            } else if is_paused && !st.needs_refresh && !bridge.has_rpc_client() {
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

            let mut card = crate::ui::surface_effects::island(theme.get(), RADIUS_PANEL)
                .test_id("queued-messages-tray")
                .w_full()
                .mb(px(6.0))
                .py(px(4.0))
                .px(px(4.0))
                .flex_col()
                .gap(px(2.0))
                .child(header);

            if !is_collapsed {
                let mut list = view().w_full().flex_col().gap(px(2.0));
                for (idx, item) in st.items.iter().enumerate() {
                    list = list.child(queued_message_row(
                        theme,
                        zh,
                        idx,
                        item.clone(),
                        &target_key,
                        Arc::clone(&bridge),
                        notice_bus,
                        interrupt_confirm_id,
                        callbacks.clone(),
                    ));
                }
                card = card.child(list);
            }

            card
        }))
}

#[allow(clippy::too_many_arguments)]
fn queued_message_row(
    theme: Signal<FrostTheme>,
    zh: bool,
    idx: usize,
    item: QueuedMessageItem,
    target_key: &QueueTargetKey,
    bridge: Arc<RuntimeBridge>,
    notice_bus: Option<NoticeBus>,
    interrupt_confirm_id: Signal<Option<String>>,
    callbacks: QueueStripCallbacks,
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
            .text_size(px(13.5))
            .text_color(p.graphite_base)
            .truncate()
            .flex_1(),
    );

    if item.status == "claimed" || (item.version == 0 && bridge.has_rpc_client()) {
        return view().w_full().flex_row().items_center().child(left).child(
            text(if zh { "准备中" } else { "Preparing" })
                .text_size(px(12.))
                .text_color(p.graphite_mute),
        );
    }
    // The available wire cannot identify a frozen batch or a durable
    // withdraw hand-off. Keep the original row without exposing those actions.
    if bridge.has_rpc_client() || item.status != "queued" {
        return view().w_full().flex_row().items_center().child(left);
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
        let qid = item.queue_id.clone();
        let ver = item.version;
        let fallback_text = item.full_text.clone();
        let fallback_atts: Vec<_> = item
            .attachments
            .iter()
            .map(queued_meta_to_payload)
            .collect();
        let restore_cb = Rc::clone(&callbacks.on_restore_to_draft);
        let label = if zh { "编辑" } else { "Edit" };
        peer_pressable(theme, label, move || {
            if !b.has_rpc_client() {
                // A local, never-submitted draft can be edited without a Core receipt.
                if ver == 0 && b.worker_queues.optimistic_remove(&key, &qid).is_some() {
                    restore_cb(fallback_text.clone(), fallback_atts.clone());
                }
                return;
            }
            let expected = fallback_atts.len();
            let restore = Rc::clone(&restore_cb);
            let bus = notice_bus;
            b.dispatch_queue_action(
                key.clone(),
                WorkerQueueActionKind::WithdrawToEdit,
                Some(qid.clone()),
                Some(ver),
                None,
                move |resp| match resp {
                    Some(r)
                        if r.ok
                            && r.status == "applied"
                            && r.restored_text.is_some()
                            && r.restored_attachments.len() == expected =>
                    {
                        restore(
                            r.restored_text.unwrap_or_default(),
                            r.restored_attachments
                                .iter()
                                .map(queued_meta_to_payload)
                                .collect(),
                        );
                    }
                    Some(r) if r.status == "already_dispatched" => {
                        if let Some(bus) = bus {
                            bus.info(if zh {
                                "该消息刚开始执行"
                            } else {
                                "This message just started running"
                            });
                        }
                    }
                    _ => {
                        if let Some(bus) = bus {
                            bus.warning(
                                if zh {
                                    "暂时无法确认撤回，请核对排队消息。"
                                } else {
                                    "Check the queue before editing."
                                },
                                None,
                            );
                        }
                    }
                },
            );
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
        let qid = item.queue_id.clone();
        let ver = item.version;
        let label = if zh { "删除" } else { "Delete" };
        peer_pressable(theme, label, move || {
            if !b.has_rpc_client() && ver == 0 {
                b.worker_queues.optimistic_remove(&key, &qid);
                return;
            }
            let bus = notice_bus;
            b.dispatch_queue_action(
                key.clone(),
                WorkerQueueActionKind::Cancel,
                Some(qid.clone()),
                Some(ver),
                None,
                move |resp| {
                    if let Some(r) = resp
                        && r.status == "already_dispatched"
                        && let Some(bus) = bus
                    {
                        bus.info(if zh {
                            "该消息刚开始执行"
                        } else {
                            "This message just started running"
                        });
                    }
                },
            );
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
        let icon = if att.kind == "image" {
            PeerIconName::Image
        } else {
            PeerIconName::FileText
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

/// Helper for `draft.update(|cur| *cur = merge_restored_draft(cur, &text))`
/// exported for composer & matter_composer integration.
pub fn restore_text_into_draft(draft: Signal<String>, restored_text: &str) {
    draft.update(|cur| *cur = merge_restored_draft(cur, restored_text));
}
