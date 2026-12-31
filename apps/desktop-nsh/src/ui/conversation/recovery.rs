//! Recovery is scoped to the mounted conversation. No prior attempt or file grant is replayed.
use crate::{
    rpc::{AttachmentKind, ComposerAttachmentPayload, ConversationMessage, ConversationRole},
    state::RuntimeBridge,
    ui::composer::attachments::{attachment_id, inline_key},
};
use nsh_core::prelude::*;
use std::{rc::Rc, sync::Arc};

#[derive(Clone)]
pub(crate) struct EngineSettings(pub Rc<dyn Fn()>);
#[derive(Clone)]
pub(super) struct Restore(pub Rc<dyn Fn(String)>, pub Signal<Option<String>>);

/// A projection may name an attempt outside the current history window.
/// Only a unique hydrated user input can own its inline action.
#[derive(Clone)]
pub(super) struct InlineCheck {
    pub ws: String,
    pub notice: Memo<Option<crate::state::delivery::Notice>>,
}

pub(super) fn inline_check(
    theme: Signal<crate::ui::theme::FrostTheme>,
    zh: bool,
    input: String,
    check: InlineCheck,
) -> impl IntoElement {
    use crate::ui::controls::{PeerAsyncAction, PeerButtonVariant, async_button};
    dynamic(move || {
        let n = check
            .notice
            .get()
            .filter(|n| n.input_id.as_deref() == Some(input.as_str()))?;
        let p = theme.get().palette();
        let mut row = view()
            .test_id("delivery-inline-check")
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(7.))
            .child(
                text(if zh {
                    "还不能确认是否已发送"
                } else {
                    "Delivery is unconfirmed"
                })
                .text_color(p.state_danger),
            );
        if let Some(dispatch) = use_context::<crate::ui::shell_wave4::SettingsDispatch>()
            && let Some(action) = n.confirmation.clone().or(n.action)
        {
            let label = match (n.confirmation.is_some(), zh) {
                (false, true) => "核对记录",
                (false, false) => "Check record",
                (true, true) => "确认跳过本句",
                (true, false) => "Confirm skip",
            };
            let lock = PeerAsyncAction::with_spinner_delay(180)
                .with_lock_timeout(std::time::Duration::from_secs(10));
            lock.sync_external_busy(n.busy, None);
            let ws = check.ws.clone();
            row = row.child(async_button(
                theme,
                PeerButtonVariant::Secondary,
                lock,
                label.to_owned(),
                None,
                move |_| {
                    (dispatch.0)(crate::state::AppCommand::Recover(
                        ws.clone(),
                        action.clone(),
                    ))
                },
            ));
        }
        let mut col = view().flex_col().items_end().gap(px(4.)).child(row);
        if n.confirmation.is_some() {
            col = col.child(text(n.reason).text_color(p.graphite_soft));
        }
        Some(col)
    })
}

/// Scoped actions for removing one or all failed messages in the current conversation (r45f Fix 16B).
#[derive(Clone)]
pub(super) struct FailedInputActions {
    pub remove: Rc<dyn Fn(String)>,
    pub clear_all: Rc<dyn Fn()>,
    pub unsent: Memo<std::collections::HashSet<String>>,
}

pub(super) fn install(
    ws: String,
    messages: Signal<crate::state::History<ConversationMessage>>,
    draft: Signal<String>,
    attachments: Signal<Vec<ComposerAttachmentPayload>>,
    quote: Signal<Option<crate::rpc::QuoteReference>>,
) {
    let bridge = use_context::<Arc<RuntimeBridge>>();
    let notice = signal(None);
    let pending = signal(false);
    let zh = use_context::<crate::ui::runtime_fields::RuntimeFields>()
        .is_none_or(|f| f.live.with_untracked(|s| s.locale.starts_with("zh")));

    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let queues = use_context::<crate::state::worker_queue::WorkerQueueTick>();
    let ws_check = ws.clone();
    let check = bridge.clone();
    let unsent = computed(move || {
        if !messages.with(|rows| rows.iter().any(crate::state::safely_dismissible)) {
            return Default::default();
        }
        let Some(b) = &check else {
            return Default::default();
        };
        if let Some(tick) = queues {
            let _ = tick.0.get();
        }
        let ids = |s: &crate::state::RuntimeSnapshot| {
            crate::state::local_failure::unsent(s, &ws_check, &b.worker_queues)
        };
        live.map_or_else(|| ids(&b.snapshot()), |fields| fields.live.with(ids))
    });
    let ws_rm = ws.clone();
    let bridge_rm = bridge.clone();
    let ws_clear = ws.clone();
    let bridge_clear = bridge.clone();
    // The bridge publishes the resulting history. Never optimistically erase
    // a copy after a stale or rejected request.
    provide_context(FailedInputActions {
        remove: Rc::new(move |id| {
            if let Some(b) = &bridge_rm {
                b.remove_failed_input(&ws_rm, &id);
            }
        }),
        clear_all: Rc::new(move || {
            if let Some(b) = &bridge_clear {
                b.clear_all_failed_inputs(&ws_clear);
            }
        }),
        unsent,
    });

    let resident = crate::ui::drafts::Resident::current(&ws);
    provide_context(Restore(
        Rc::new(move |id| {
            if pending.get_untracked() {
                return;
            }
            let Some(input) = messages.with_untracked(|rows| {
                rows.iter()
                    .find(|m| {
                        m.role == ConversationRole::User
                            && (m.id == id || m.input_id.as_ref() == Some(&id))
                    })
                    .cloned()
            }) else {
                notice.set(Some(
                    if zh {
                        "请先加载原消息。"
                    } else {
                        "Load the original message first."
                    }
                    .into(),
                ));
                return;
            };
            let Some(owner) = resident.clone() else {
                return;
            };
            let Some(point) = owner.point() else {
                notice.set(Some(crate::state::send_check::unsupported(zh).into()));
                return;
            };
            let local = crate::state::is_local_submit_failure(&input);
            let ws = ws.clone();
            let bridge = bridge.clone();
            let still_local = move |runtime: &RuntimeBridge, ws: &str| {
                !local
                    || crate::state::local_failure::unsent(
                        &runtime.snapshot(),
                        ws,
                        &runtime.worker_queues,
                    )
                    .contains(&id)
            };
            if !still_local(&owner.bridge, &ws) {
                return;
            }
            pending.set(true);
            notice.set(None);
            let _task = spawn(async move {
                let mut ready = Vec::new();
                let count = input.attachments.len();
                for mut a in input.attachments {
                    if !owner.bridge.unchanged(&point, true) {
                        break;
                    }
                    a.local_path = None;
                    if a.kind == AttachmentKind::Image {
                        if a.data_url.is_none()
                            && let Some(digest) = a.blob_digest.clone()
                            && let Some(b) = &bridge
                        {
                            a.data_url = b
                                .input_image(ws.clone(), Some(digest), None, a.mime_type.clone())
                                .await
                                .map(|(_, url)| url);
                        }
                        let Some(key) = a
                            .data_url
                            .as_deref()
                            .filter(|url| url.starts_with("data:image/"))
                            .and_then(inline_key)
                        else {
                            continue;
                        };
                        if a.blob_digest.as_ref().is_some_and(|d| *d != key) {
                            continue;
                        }
                        a.blob_digest = None;
                        a.text = None;
                    } else if a.kind == AttachmentKind::File {
                        // A digest alone is not proof that this file is still available.
                        continue;
                    } else if a.kind != AttachmentKind::Text || a.text.is_none() {
                        continue;
                    }
                    a.id = attachment_id("restore");
                    ready.push(a);
                }
                if !pending.try_set(false) {
                    return;
                }
                if !draft.get_untracked().is_empty()
                    || !attachments.with_untracked(Vec::is_empty)
                    || quote.get_untracked().is_some()
                    || !owner.bridge.unchanged(&point, true)
                {
                    notice.set(Some(
                        if zh {
                            "请先保存或清空当前草稿。"
                        } else {
                            "Save or clear the current draft first."
                        }
                        .into(),
                    ));
                    return;
                }
                if !still_local(&owner.bridge, &ws) {
                    return;
                }
                if ready.len() != count {
                    notice.set(Some(
                        if zh {
                            "附件不完整，原消息已保留。"
                        } else {
                            "Some attachments are missing. The original message is saved."
                        }
                        .into(),
                    ));
                    return;
                }
                batch(|| {
                    draft.set(input.content);
                    attachments.set(ready);
                });
            });
        }),
        notice,
    ));
}

pub(super) fn batch_entry(
    theme: Signal<crate::ui::theme::FrostTheme>,
    zh: bool,
) -> impl IntoElement {
    let actions = use_context::<FailedInputActions>();
    dynamic(move || {
        let actions = actions.as_ref()?;
        let clear = actions.clear_all.clone();
        (actions.unsent.with(|ids| ids.len() >= 2)).then(|| {
            crate::ui::controls::secondary_button(
                theme,
                if zh {
                    "隐藏未发送项"
                } else {
                    "Hide unsent messages"
                },
                None,
                move || clear(),
            )
            .test_id("clear-all-failed-inputs")
        })
    })
}

/// Only a hydrated main-chat user row may present the projected retry.
/// The callback keeps that exact action even when a later projection arrives.
#[derive(Clone)]
pub(super) struct Retry {
    bridge: Arc<RuntimeBridge>,
    click: crate::state::RecordedRetry,
    submitted: Signal<bool>,
    reviewing: Signal<bool>,
}

impl Retry {
    /// A different version or risk can keep the same failure text and
    /// retryable bit. Invalidate only that footer, preserving the keyed body.
    pub(super) fn watch(
        row: Memo<Option<ConversationMessage>>,
    ) -> Memo<Option<crate::state::RecordedRetry>> {
        let scope = use_context::<InlineCheck>();
        let fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
        computed(move || {
            row.with(|msg| {
                let msg = msg.as_ref()?;
                let diagnostic = msg.cards.iter().find_map(|card| match card {
                    crate::rpc::ConversationCard::Failure(f) if f.retryable => {
                        Some(&f.diagnostic_id)
                    }
                    _ => None,
                })?;
                let ws = &scope.as_ref()?.ws;
                let input = msg.input_id.as_deref()?;
                fields?.live.with(|s| {
                    crate::state::RecordedRetry::offered(s, ws, input, &msg.id, diagnostic)
                })
            })
        })
    }

    pub(super) fn capture(
        input: Option<&str>,
        anchor: Option<&str>,
        diagnostic: &str,
    ) -> Option<Self> {
        let check = use_context::<InlineCheck>()?;
        let bridge = use_context::<Arc<RuntimeBridge>>()?;
        let click = bridge.recorded_retry(&check.ws, input?, anchor?, diagnostic)?;
        Some(Self {
            bridge,
            click,
            submitted: signal(false),
            reviewing: signal(false),
        })
    }

    pub(super) fn confirmation(
        self,
        theme: Signal<crate::ui::theme::FrostTheme>,
        zh: bool,
    ) -> impl IntoElement {
        use crate::ui::{controls::PeerButton, theme::FONT_SIZE_META};
        dynamic(move || {
            let reviewing = self.reviewing;
            let submitted = self.submitted;
            if !reviewing.get() || submitted.get() {
                return None;
            }
            let bridge = self.bridge.clone();
            let click = self.click.clone();
            let warning = if zh {
                "之前的操作可能已生效。重试会重新发送原消息及附件，可能重复操作并产生费用。"
            } else {
                "Earlier actions may have taken effect. Resending the message and attachments may repeat actions and incur charges."
            };
            Some(
                view()
                    .w_full()
                    .min_w_0()
                    .flex_col()
                    .gap(px(6.))
                    .py(px(6.))
                    .child(
                        text(warning)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(theme.get().palette().graphite_soft),
                    )
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .justify_end()
                            .items_center()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                PeerButton::secondary(theme, if zh { "取消" } else { "Cancel" })
                                    .on_press(move || reviewing.set(false))
                                    .build()
                                    .test_id("cancel-recorded-retry"),
                            )
                            .child(
                                PeerButton::primary(
                                    theme,
                                    if zh { "确认重试" } else { "Confirm retry" },
                                )
                                .on_press(move || {
                                    if reviewing.get_untracked() && !submitted.get_untracked() {
                                        reviewing.set(false);
                                        submitted
                                            .set(bridge.submit_recorded_retry(click.clone(), true));
                                    }
                                })
                                .build()
                                .test_id("confirm-recorded-retry"),
                            ),
                    )
                    .test_id("recorded-retry-warning"),
            )
        })
    }

    pub(super) fn control(
        self,
        theme: Signal<crate::ui::theme::FrostTheme>,
        zh: bool,
    ) -> impl IntoElement {
        use crate::ui::{controls::PeerButton, icons::PeerIconName, theme::FONT_SIZE_META};
        dynamic(move || {
            let submitted = self.submitted;
            if submitted.get() {
                let status = if zh {
                    "已请求重试"
                } else {
                    "Retry requested"
                };
                return view().child(
                    text(status)
                        .text_color(theme.get().palette().graphite_soft)
                        .text_size(px(FONT_SIZE_META)),
                );
            }
            let bridge = self.bridge.clone();
            let click = self.click.clone();
            let reviewing = self.reviewing;
            view().child(
                PeerButton::secondary(theme, if zh { "重试" } else { "Retry" })
                    .height(24.)
                    .padding_x(8.)
                    .icon_leading(PeerIconName::Refresh, 12.)
                    .on_press(move || {
                        if !submitted.get_untracked() {
                            if click.needs_confirmation() {
                                reviewing.set(true);
                            } else {
                                submitted.set(bridge.submit_recorded_retry(click.clone(), false));
                            }
                        }
                    })
                    .build()
                    .test_id("retry-recorded-input"),
            )
        })
    }
}
