//! Same tray and composer, with one negotiated operation per gesture.
use super::*;
#[cfg(test)]
mod tests;
use crate::state::worker_queue::{
    QueueTargetState,
    controls::{Frame, Outcome, Press},
    payload_to_queued_meta, queued_meta_to_payload,
};
use peer_contract::delivery_receipt::{TrayAction as Action, TrayEditor};

#[derive(Clone)]
pub(super) struct Controls {
    bridge: Arc<RuntimeBridge>,
    key: QueueTargetKey,
    callbacks: QueueStripCallbacks,
    owner: Owner,
    instance: String,
    busy: Signal<bool>,
    blocked: Signal<bool>,
    zh: bool,
    notices: Option<NoticeBus>,
}

pub(super) struct Rendered {
    controls: Controls,
    frame: Option<Frame>,
    held: Option<Arc<Press>>,
}

impl QueueStripCallbacks {
    fn transfer(&self, row: &QueuedMessageItem, revision: u64, apply: bool) -> bool {
        self.transfer_from(row, revision, apply, None)
    }

    fn transfer_from(
        &self,
        row: &QueuedMessageItem,
        revision: u64,
        apply: bool,
        source: Option<&crate::state::send_check::ClickSource>,
    ) -> bool {
        if self.guard.revision.try_get() != Some(revision)
            || self.guard.selected.try_get() != Some(false)
            || row.status != "queued"
            || row.version == 0
            || row.attachment_count as usize != row.attachments.len()
            || (row.full_text.trim().is_empty() && row.attachments.is_empty())
        {
            return false;
        }
        if let Some(original) = &row.main_original {
            return (!apply || source.is_some())
                && original.matches(row)
                && !crate::state::drafts::needs_staging(&original.attachments)
                && (self.accept)(TrayDraft {
                    text: &row.full_text,
                    files: Some(original.attachments.clone()),
                    apply,
                    original: Some((original, source)),
                });
        }
        if row.attachments.iter().any(|m| {
                m.kind != "image"
                    || m.path.is_some()
                    || m.size_bytes.is_none_or(|n| n == 0)
                    || m.data_url.is_none()
            })
        {
            return false;
        }
        let files: Vec<_> = row.attachments.iter().map(queued_meta_to_payload).collect();
        if !crate::state::drafts::unique_files(&files)
            || !files
                .iter()
                .zip(&row.attachments)
                .all(|(file, part)| crate::state::drafts::complete_image(file, part))
            || !files
                .iter()
                .map(payload_to_queued_meta)
                .eq(row.attachments.iter().cloned())
        {
            return false;
        }
        (self.accept)(TrayDraft {
            text: &row.full_text,
            files: Some(files),
            original: None,
            apply,
        })
    }
}

impl Controls {
    pub(super) fn mount(
        bridge: &Arc<RuntimeBridge>,
        key: &QueueTargetKey,
        callbacks: &QueueStripCallbacks,
        blocked: Signal<bool>,
        zh: bool,
    ) -> Option<Self> {
        #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
        if key.target_kind != peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat {
            return None;
        }
        // Mount once with the editor. The reader can connect later, without
        // remounting this draft or authorizing an action on its own.
        Some(Self {
            bridge: bridge.clone(),
            key: key.clone(),
            callbacks: callbacks.clone(),
            owner: Owner::current(),
            instance: crate::ui::shell::next_op_id("queue-editor"),
            busy: signal(false),
            blocked,
            zh,
            notices: use_context(),
        })
    }

    pub(super) fn render(&self, state: &QueueTargetState) -> Rendered {
        Rendered {
            controls: self.clone(),
            frame: self.bridge.tray_frame(&self.key, state),
            held: self.bridge.held_tray(&self.key, state.current_epoch),
        }
    }

    fn click(&self, frame: &Frame, row: &QueuedMessageItem, action: Action) {
        if self.busy.try_get() != Some(false) {
            return;
        }
        let Some(revision) = self.callbacks.guard.revision.try_get() else {
            return;
        };
        let editor = if action == Action::WithdrawToEdit {
            if !self.callbacks.transfer(row, revision, false) {
                self.blocked.set(true);
                return;
            }
            Some(TrayEditor {
                instance: self.instance.clone(),
                revision,
            })
        } else {
            None
        };
        let Some(press) = self.bridge.begin_tray(
            frame,
            row,
            action,
            crate::ui::shell::next_op_id("tray"),
            editor,
        ) else {
            self.blocked.set(true);
            return;
        };
        self.run(press, revision, false);
    }

    fn run(&self, press: Arc<Press>, revision: u64, lookup: bool) {
        if self.busy.try_get() != Some(false) {
            return;
        }
        self.busy.set(true);
        self.blocked.set(false);
        let c = self.clone();
        // The clicked row can be retired by the first queue notification.
        // Only unmounting the owning editor may cancel its local callback.
        let _job = self.owner.run(|| {
            spawn(async move {
                let outcome = c.bridge.run_tray(press.clone(), lookup).await;
                if c.busy.try_get() != Some(true) {
                    return;
                }
                batch(|| {
                    c.busy.set(false);
                    match outcome {
                        Outcome::Skipped => c.blocked.set(true),
                        Outcome::Unconfirmed => {}
                        Outcome::Returned(reader) => {
                            if c.bridge.tray_still_owned(&press,&reader)
                                && c.bridge.worker_queues.finish(&press)
                                && let Some(bus)=c.notices
                            {
                                bus.warning(if c.zh { "准备失败，消息已保留在队首，队列已暂停。" }
                                    else { "Could not prepare the message. It is first in the paused queue." },None);
                            }
                        }
                        Outcome::Applied(reader) => {
                            if !c.bridge.tray_still_owned(&press, &reader) {
                                return;
                            }
                            if let Some(row) = press.original() {
                                if !c.callbacks.transfer(row, revision, false) {
                                    return;
                                }
                                // This callback and the guard live on the same UI
                                // thread. No yield or signal effect until batch end.
                                if !c.callbacks.transfer_from(row, revision, true, Some(press.original_source())) {
                                    return;
                                }
                            }
                            if c.bridge.worker_queues.finish(&press)
                                && let Some(bus) = c.notices
                            {
                                bus.info(match (press.action(), c.zh) {
                                    (Action::SendNow, true) => "已置顶，本轮结束后优先发送",
                                    (Action::SendNow, false) => {
                                        "Moved to the front for the next turn"
                                    }
                                    (Action::WithdrawToEdit, true) => "已取回到输入框",
                                    (Action::WithdrawToEdit, false) => "Returned to the draft",
                                    (Action::Cancel, true) => "已从队列删除",
                                    (Action::Cancel, false) => "Removed from queue",
                                    (Action::ResumeQueue, true) => "已恢复队列",
                                    (Action::ResumeQueue, false) => "Queue resumed",
                                });
                            }
                        }
                    }
                });
            })
        });
    }
}

impl Rendered {
    pub(super) fn enabled(&self) -> bool {
        self.frame.as_ref().is_some_and(|f| {
            [
                Action::SendNow,
                Action::Cancel,
                Action::WithdrawToEdit,
                Action::ResumeQueue,
            ]
            .into_iter()
            .any(|a| f.offers(&self.controls.bridge, a))
        })
    }

    pub(super) fn status(&self, theme: Signal<FrostTheme>) -> Option<View> {
        let c = self.controls.clone();
        let p = theme.get().palette();
        let zh = c.zh;
        let line = view()
            .w_full()
            .flex_row()
            .items_center()
            .px(px(12.))
            .gap(px(6.));
        if c.busy.get() {
            return Some(
                line.child(
                    text(if zh {
                        "正在核对排队消息…"
                    } else {
                        "Checking the queue…"
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
            );
        }
        let held = self.held.clone()?;
        let edit = held.action() == Action::WithdrawToEdit;
        let hint = match (zh, edit) {
            (true, true) => "消息待核对，请在输入框空闲时取回。",
            (false, true) => "Check the transfer with an empty draft.",
            (true, false) => "操作结果待核对，未重复提交。",
            (false, false) => "Result pending. No action repeated.",
        };
        let label = match (zh, edit) {
            (true, true) => "核对并取回",
            (false, true) => "Check and restore",
            (true, false) => "核对结果",
            (false, false) => "Check result",
        };
        Some(
            line.child(
                text(hint)
                    .flex_1()
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            )
            .child(
                peer_pressable(theme, label, move || {
                    let Some(revision) = c.callbacks.guard.revision.try_get() else {
                        return;
                    };
                    c.run(held.clone(), revision, true);
                })
                .test_id("queued-messages-check")
                .h(px(28.))
                .px(px(8.))
                .rounded(px(RADIUS_CHIP))
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(p.control_hover))
                .child(
                    text(label)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base),
                ),
            ),
        )
    }

    fn available(&self, action: Action) -> Option<Frame> {
        let f = self.frame.as_ref()?;
        (self.held.is_none()
            && !self.controls.busy.get()
            && f.offers(&self.controls.bridge, action))
        .then(|| f.clone())
    }

    pub(super) fn resume(
        &self,
        theme: Signal<FrostTheme>,
        first: &QueuedMessageItem,
    ) -> Option<View> {
        let f = self.available(Action::ResumeQueue)?;
        let c = self.controls.clone();
        Some(resume_button(theme, c.zh, first, move |row, action| {
            c.click(&f, row, action)
        }))
    }

    pub(super) fn row(
        &self,
        theme: Signal<FrostTheme>,
        idx: usize,
        item: &QueuedMessageItem,
        left: View,
    ) -> View {
        action_row(
            theme,
            self.controls.zh,
            idx,
            item,
            left,
            |action, original| {
                let f = self.available(action)?;
                let c = self.controls.clone();
                Some(move || c.click(&f, &original, action))
            },
        )
    }
}

fn resume_button(
    theme: Signal<FrostTheme>,
    zh: bool,
    first: &QueuedMessageItem,
    click: impl Fn(&QueuedMessageItem, Action) + 'static,
) -> View {
    let row = first.clone();
    let p = theme.get().palette();
    let label = if zh { "继续发送" } else { "Resume" };
    peer_pressable(theme, label, move || click(&row, Action::ResumeQueue))
        .test_id("queued-messages-resume")
        .flex_shrink_0()
        .h(px(24.))
        .px(px(9.))
        .mr(px(6.))
        .rounded(px(RADIUS_CHIP))
        .bg(p.control_fill)
        .flex_row()
        .items_center()
        .gap(px(4.))
        .hover(move |s| s.bg(p.control_hover))
        .active(move |s| s.bg(p.control_active))
        .child(peer_icon(PeerIconName::Play, 10.5, p.graphite_base))
        .child(
            text(label)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_base)
                .whitespace_nowrap(),
        )
}

fn action_row<C: Fn() + 'static>(
    theme: Signal<FrostTheme>,
    zh: bool,
    idx: usize,
    item: &QueuedMessageItem,
    left: View,
    bind: impl Fn(Action, Rc<QueuedMessageItem>) -> Option<C>,
) -> View {
    let p = theme.get().palette();
    let mut row = view()
        .test_id(&format!("queued-row-{idx}"))
        .w_full()
        .h(px(38.))
        .px(px(12.))
        .rounded(px(RADIUS_ROW))
        .flex_row()
        .items_center()
        .gap(px(4.))
        .hover(move |s| s.bg(p.control_hover))
        .child(left);
    let item = Rc::new(item.clone());
    for (action, id, label, icon, size) in [
        (
            Action::SendNow,
            "send-now",
            if zh {
                "置顶优先发送"
            } else {
                "Prioritize next"
            },
            PeerIconName::ArrowRight,
            15.,
        ),
        (
            Action::WithdrawToEdit,
            "edit",
            if zh { "编辑" } else { "Edit" },
            PeerIconName::Pencil,
            14.,
        ),
        (
            Action::Cancel,
            "delete",
            if zh { "删除" } else { "Delete" },
            PeerIconName::Trash,
            14.,
        ),
    ] {
        let Some(click) = bind(action, item.clone()) else {
            continue;
        };
        row = row.child(
            peer_pressable(theme, label, click)
                .test_id(&format!("queued-row-{idx}-{id}"))
                .w(px(28.))
                .h(px(28.))
                .rounded(px(RADIUS_CHIP))
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(p.control_hover))
                .active(move |s| s.bg(p.control_active))
                .child(peer_icon(icon, size, p.graphite_soft)),
        );
    }
    row
}
