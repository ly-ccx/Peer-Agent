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
        QuoteReference, RuntimeBinding, RuntimeCatalogState, WorkspaceAccessLevel,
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

pub mod cards;
pub mod markdown;
pub mod message_list;
pub mod quiet_rail;
pub mod reply_bubble;

/// Top-level callbacks connecting the conversation view back to `shell.rs` & `RuntimeBridge`.
#[derive(Clone)]
pub struct BotConversationCallbacks {
    pub on_send_message: SendMessageCallback,
    pub on_stop_response: Rc<dyn Fn(Option<String>)>,
    pub on_load_older: Rc<dyn Fn(Option<String>)>,
    pub on_open_matter: Rc<dyn Fn(String)>,
    pub on_answer_decision: AnswerDecisionCallback,
    pub on_decide_approval: Rc<dyn Fn(String, bool, String)>,
    pub on_act_handoff: Rc<dyn Fn(String, String)>,
    pub on_retry_turn: Rc<dyn Fn(String)>,
    pub on_switch_runtime: Rc<dyn Fn(RuntimeBinding)>,
    pub on_set_access: Rc<dyn Fn(WorkspaceAccessLevel)>,
    pub on_set_git_base: Rc<dyn Fn(String, String)>,
    pub on_request_prediction: Rc<dyn Fn(InputPredictionRequest)>,
    pub on_cancel_prediction: Rc<dyn Fn(String)>,
    pub on_open_link: Rc<dyn Fn(String)>,
    pub on_expand_canvas: Rc<dyn Fn()>,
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

    let messages_sig = signal(thread.messages.clone());
    let has_older_sig = signal(thread.has_older);
    let placeholder_sig = signal(
        thread
            .live_turn
            .as_ref()
            .and_then(|lt| lt.visible_placeholder_chars()),
    );
    let highlighted_msg = signal(Option::<String>::None);
    let list_ref = element_ref();

    let draft = signal(String::new());
    let quote = signal(thread.draft_quote.clone());
    let attachments = signal(thread.draft_attachments.clone());

    let generating = thread.live_turn.as_ref().is_some_and(|lt| !lt.finished)
        || thread.messages.iter().any(|m| m.streaming);
    let active_turn_id = thread
        .live_turn
        .as_ref()
        .filter(|lt| !lt.finished)
        .map(|lt| lt.turn_id.clone());

    let effective_runtime = thread
        .active_runtime
        .clone()
        .or_else(|| bot.active_runtime_binding.clone())
        .or_else(|| bot.profile.runtime_binding.clone());

    let next_before = thread.next_before.clone();
    let on_load_older = {
        let cb = Rc::clone(&callbacks.on_load_older);
        Rc::new(move || cb(next_before.clone()))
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
                lref.scroll_to_index(idx_u32, percentage(0.35), px(0.0), true);
                hl.set(Some(target_id));
            }
        })
    };

    let row_callbacks = MessageRowCallbacks {
        on_quote: Rc::new(move |q: QuoteReference| quote.set(Some(q))),
        on_jump_message: Rc::clone(&locate_quote),
        on_open_link: Rc::clone(&callbacks.on_open_link),
        on_expand_canvas: Rc::clone(&callbacks.on_expand_canvas),
        cards: CardCallbacks {
            on_open_matter: Rc::clone(&callbacks.on_open_matter),
            on_answer_decision: Rc::clone(&callbacks.on_answer_decision),
            on_decide_approval: Rc::clone(&callbacks.on_decide_approval),
            on_act_handoff: Rc::clone(&callbacks.on_act_handoff),
            on_retry_turn: Rc::clone(&callbacks.on_retry_turn),
        },
    };

    let stop_turn_id = active_turn_id;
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
        generating,
        narrow_three_pane,
        access_level,
        git_overview,
        runtime_catalog,
        active_runtime: effective_runtime,
        runtime_popover_open,
        airspace,
        callbacks: ComposerCallbacks {
            on_send: Rc::clone(&callbacks.on_send_message),
            on_stop: Rc::new(move || on_stop_cb(stop_turn_id.clone())),
            on_locate_quote: locate_quote,
            on_switch_runtime: Rc::clone(&callbacks.on_switch_runtime),
            on_set_access: Rc::clone(&callbacks.on_set_access),
            on_set_git_base: Rc::clone(&callbacks.on_set_git_base),
            on_request_prediction: Rc::clone(&callbacks.on_request_prediction),
            on_cancel_prediction: Rc::clone(&callbacks.on_cancel_prediction),
        },
    });

    let bottom_dock = view()
        .w_full()
        .items_center()
        .px(px(16.0))
        .pb(px(14.0))
        .pt(px(6.0))
        .flex_shrink_0()
        .child(
            view()
                .w_full()
                .max_w(px(760.0))
                .flex_col()
                .gap(px(8.0))
                .when_some(thread.needs_you_banner.as_ref(), |col, banner| {
                    col.child(needs_you_bottom_bar(
                        theme,
                        strings,
                        banner,
                        Rc::clone(&callbacks.on_open_matter),
                    ))
                })
                .child(composer),
        );

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex_col()
        .child(virtualized_message_list(
            theme,
            strings,
            bot.display_name().to_owned(),
            messages_sig,
            has_older_sig,
            placeholder_sig,
            highlighted_msg,
            list_ref,
            airspace,
            on_load_older,
            row_callbacks,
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
