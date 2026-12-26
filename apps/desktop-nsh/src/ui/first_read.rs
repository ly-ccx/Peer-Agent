//! One presentation for all transcript adapters. No delay, modal layer, focus
//! change, scroll command or synthetic conversation row.
use super::{
    controls::{PeerButton, spinner},
    theme::FrostTheme,
};
use crate::state::reads::Window;
use nsh_core::prelude::*;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Waiting,
    Failed,
    Empty,
    Content,
    RefreshFailed,
}
impl Phase {
    pub(super) fn for_selection(
        self,
        fields: Option<super::runtime_fields::RuntimeFields>,
    ) -> Self {
        if self == Self::Waiting
            && fields.is_some_and(|f| f.live.with(|s| s.ready && !s.connected && !s.reconnecting))
        {
            Self::Failed
        } else {
            self
        }
    }
    pub(super) fn from_window(read: &Window, visible: bool) -> Self {
        if visible || read.confirmed {
            if read.failed() {
                Self::RefreshFailed
            } else if visible {
                Self::Content
            } else {
                Self::Empty
            }
        } else if read.failed() {
            Self::Failed
        } else {
            Self::Waiting
        }
    }
}

pub(super) fn feedback(
    theme: Signal<FrostTheme>,
    zh: bool,
    phase: Memo<Phase>,
    bottom: f32,
    retry_id: &'static str,
    retry: impl Fn() + 'static,
) -> impl IntoElement {
    let retry = Rc::new(retry);
    dynamic(move || {
        let current = phase.get();
        let p = theme.get().palette();
        let retry = retry.clone();
        let button = move || {
            PeerButton::secondary(theme, if zh { "重新加载" } else { "Reload" })
                .height(30.)
                .radius(15.)
                .padding_x(14.)
                .on_press(move || retry())
                .build()
                .test_id(retry_id)
        };
        let frame = view()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .items_center()
            .justify_center()
            .pointer_events(nsh_core::PointerEvents::BoxNone);
        let label = |v| {
            text(v)
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_soft)
        };
        match current {
            Phase::Waiting => frame
                .top(px(0.))
                .bottom(px(bottom))
                .flex_row()
                .gap(px(8.))
                .pointer_events(nsh_core::PointerEvents::None)
                .test_id("conversation-loading")
                .child(spinner(16., p.graphite_soft))
                .child(label(if zh {
                    "正在加载会话…"
                } else {
                    "Loading conversation…"
                })),
            Phase::Failed => frame
                .top(px(0.))
                .bottom(px(bottom))
                .flex_col()
                .gap(px(12.))
                .child(label(if zh {
                    "暂时无法读取会话"
                } else {
                    "Unable to load this conversation"
                }))
                .child(button()),
            Phase::RefreshFailed => frame
                .top(px(52.))
                .flex_row()
                .gap(px(8.))
                .child(label(if zh {
                    "暂时无法刷新会话"
                } else {
                    "Unable to refresh this conversation"
                }))
                .child(button()),
            _ => view()
                .absolute()
                .pointer_events(nsh_core::PointerEvents::None),
        }
    })
}
