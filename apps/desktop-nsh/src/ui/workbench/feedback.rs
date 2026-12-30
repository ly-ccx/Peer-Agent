//! Floating borderless Selection Feedback (`划词反馈`) capsule:
//! Appears when the user selects lines or a directory in Documents / Source / Diff / Files,
//! allowing one-click structured injection into the main conversation Composer quote area.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, input},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{QuoteReference, SelectionFeedbackItem},
    ui::{
        controls::{popover_card, primary_button, secondary_button},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme, RADIUS_CHIP, RADIUS_ROW,
        },
    },
};

/// Active selection captured from Document Preview, Source, Diff, or Directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSelectionDraft {
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub excerpt: String,
    pub source_label: String,
}

impl ActiveSelectionDraft {
    pub fn line_range_label(&self) -> String {
        if self.start_line == 0 && self.end_line == 0 {
            "dir".to_owned()
        } else if self.start_line == self.end_line {
            format!("L{}", self.start_line)
        } else {
            format!("L{}-L{}", self.start_line, self.end_line)
        }
    }

    pub fn into_feedback_item(&self, comment: String) -> SelectionFeedbackItem {
        SelectionFeedbackItem {
            file_path: self.file_path.clone(),
            start_line: self.start_line,
            end_line: self.end_line,
            excerpt: self.excerpt.clone(),
            comment,
            source_label: self.source_label.clone(),
        }
    }

    pub fn to_quote_reference(&self, comment: String) -> QuoteReference {
        let item = self.into_feedback_item(comment);
        QuoteReference {
            message_id: format!(
                "ref:{}:{}-{}",
                item.file_path, item.start_line, item.end_line
            ),
            sender_name: item.source_label.clone(),
            excerpt: item.format_quote_excerpt(),
        }
    }
}

/// Renders the floating borderless `引用反馈` capsule when a selection is active.
pub fn selection_feedback_capsule(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    selection: Signal<Option<ActiveSelectionDraft>>,
    on_inject: Rc<dyn Fn(SelectionFeedbackItem)>,
) -> View {
    let comment = signal(String::new());

    view().child(when(
        move || selection.get().is_some(),
        move || {
            let Some(sel) = selection.get() else {
                return view().into_element();
            };
            let sel_for_submit = sel.clone();
            let inject_cb = Rc::clone(&on_inject);

            popover_card(theme)
                .w_full()
                .p(px(10.0))
                .flex_col()
                .gap(px(7.0))
                .label(strings.wb_feedback_pill_title)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(peer_icon(PeerIconName::Quote, 13.0, move || {
                                    theme.get().palette().graphite_base
                                }))
                                .child(
                                    text(strings.wb_feedback_pill_title)
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme.get().palette().graphite_base),
                                )
                                .child(
                                    text(format!("{} · {}", sel.file_path, sel.line_range_label()))
                                        .font_family(FONT_STACK_MONO)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .truncate()
                                        .text_color(move || theme.get().palette().graphite_soft),
                                ),
                        )
                        .child(secondary_button(
                            theme,
                            strings.wb_ext_gate_cancel,
                            None,
                            move || {
                                comment.set(String::new());
                                selection.set(None);
                            },
                        )),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(move || theme.get().palette().paper_sunken)
                        .child(
                            text(sel.excerpt.clone())
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(move || theme.get().palette().graphite_soft),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            input()
                                .flex_1()
                                .h(px(30.0))
                                .px(px(9.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(move || theme.get().palette().paper_sunken)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(move || theme.get().palette().graphite_base)
                                .placeholder(strings.wb_feedback_comment_placeholder)
                                .value(move || comment.get())
                                .on_change(move |v: &str| comment.set(v.to_owned())),
                        )
                        .child(primary_button(
                            theme,
                            strings.wb_feedback_inject_btn,
                            Some(PeerIconName::Send),
                            move || {
                                let note = comment.get_untracked();
                                let item = sel_for_submit.into_feedback_item(note);
                                comment.set(String::new());
                                selection.set(None);
                                inject_cb(item);
                            },
                        )),
                )
                .into_element()
        },
    ))
}
