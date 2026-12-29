//! With no explicit milestones, show the same open task books as the work panel.
//! A count of open matters carries no information about completed milestones.
use super::*;
use crate::rpc::MatterProjectionItem;

pub(super) fn open_matters(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    items: Option<Vec<MatterProjectionItem>>,
) -> View {
    let p = theme.get().palette();
    let locale = strings.locale;
    let mut card = raised_section_card(theme)
        .w_full()
        .p(px(12.))
        .flex_col()
        .gap(px(8.))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(strings.active_matters_label)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base),
                )
                .when_some(items.as_ref().map(Vec::len), |v, count| {
                    v.child(neutral_badge(theme, strings.open_matters_count(count)))
                }),
        );
    if items.as_ref().is_none_or(Vec::is_empty) {
        let note = if items.is_some() {
            strings.no_open_matters
        } else if locale.is_zh() {
            "尚未收到任务书状态"
        } else {
            "Waiting for matter updates"
        };
        card = card.child(
            text(note)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
        );
    }
    for matter in items.into_iter().flatten() {
        let mut title = matter.pure_title(locale);
        if title.trim().is_empty() || title == matter.matter_id {
            title = matter.number.map(|n| format!("#{n}")).unwrap_or_else(|| {
                if locale.is_zh() {
                    "未命名任务书".into()
                } else {
                    "Untitled matter".into()
                }
            });
        }
        let badge = matter.authoritative_badge(locale).trim();
        let detail = matter.detail_line(locale).filter(|s| *s != badge);
        card = card.child(
            view()
                .w_full()
                .p(px(8.))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .flex_col()
                .gap(px(3.))
                .child(
                    text(title)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .when(!badge.is_empty() || detail.is_some(), |v| {
                    v.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(status_dot(matter.tone(), 6.5, None, p))
                            .when(!badge.is_empty(), |v| {
                                v.child(
                                    text(badge.to_owned())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                )
                            })
                            .when_some(detail, |v, s| {
                                v.child(
                                    text(s.to_owned())
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                )
                            }),
                    )
                }),
        );
    }
    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(scroll().flex_1().child(card))
}
