//! Multi-Bot Group Chat `@mention` autocomplete model and borderless Frost v2
//! popover (`MentionPicker`).
//!
//! Linked to [`OverlayAirspaceCoordinator`] (`OVERLAY_MENTION_PICKER`) so any
//! inline Canvas or Mermaid WebView suspends cleanly while the picker is open.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{BotListItem, GroupMentionSpan},
    ui::{
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        i18n::UiStrings,
        surface_effects::{Panel, popover},
        theme::{FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_ROW},
    },
};

/// Active `@query` span detected at the end of the group composer draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionQuery {
    /// Byte index of the triggering `@` character inside the draft string.
    pub at_byte: usize,
    /// Query text typed immediately after `@` (without leading `@`).
    pub query: String,
}

/// Detects an active `@mention` query at the end of `draft`.
///
/// Triggers when `@` is at index 0 or preceded by whitespace / punctuation, and
/// no whitespace or newline occurs between `@` and the end of `draft`.
pub fn extract_mention_query(draft: &str) -> Option<MentionQuery> {
    let at_byte = draft.rfind('@')?;
    let after = &draft[at_byte + 1..];
    if after
        .chars()
        .any(|c| c.is_whitespace() || c == '\n' || c == '\r')
    {
        return None;
    }
    if at_byte > 0 {
        let prev = draft[..at_byte].chars().next_back()?;
        if prev.is_alphanumeric() || prev == '_' {
            return None;
        }
    }
    Some(MentionQuery {
        at_byte,
        query: after.to_owned(),
    })
}

/// Lightweight ASCII / pinyin-initial token matching so typing `@peer`, `@codex`,
/// `@jg` ("架构"), `@sj` ("视觉"), or Chinese prefixes narrows candidates cleanly.
fn matches_member_query(bot: &BotListItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let name_lower = bot.display_name().to_lowercase();
    if name_lower.contains(query_lower) {
        return true;
    }
    if bot.workspace_id.to_lowercase().contains(query_lower) {
        return true;
    }
    if let Some(ref role) = bot.profile.role_summary
        && role.to_lowercase().contains(query_lower)
    {
        return true;
    }
    let (exec, manifest) = bot.effective_runtime();
    if exec.is_some_and(|e| e.to_lowercase().contains(query_lower))
        || manifest.is_some_and(|m| m.to_lowercase().contains(query_lower))
    {
        return true;
    }
    // Common Chinese role-token pinyin shortcuts for rapid keyboard selection.
    let pinyin_aliases: &[(&str, &str)] = &[
        ("架构", "jiagou jg arch"),
        ("视觉", "shijue sj visual frost"),
        ("巡检", "xunjian xj qa"),
        ("发布", "fabu fb release"),
        ("核心", "hexin hx core"),
        ("设计", "sheji sj design"),
        ("总管", "zongguan zg global"),
    ];
    for (han, aliases) in pinyin_aliases {
        if (name_lower.contains(han)
            || bot
                .profile
                .role_summary
                .as_deref()
                .is_some_and(|r| r.contains(han)))
            && aliases
                .split_whitespace()
                .any(|tok| tok.starts_with(query_lower))
        {
            return true;
        }
    }
    false
}

/// Filters group member Bots matching `query` while preserving roster order.
pub fn filter_mention_candidates<'a>(
    members: &'a [&'a BotListItem],
    query: &str,
) -> Vec<&'a BotListItem> {
    let q = query.trim().to_lowercase();
    members
        .iter()
        .copied()
        .filter(|b| matches_member_query(b, &q))
        .collect()
}

/// Replaces the active `@query` span in `draft` with `@<BotDisplayName> ` and
/// returns the updated draft plus structured [`GroupMentionSpan`].
pub fn insert_mention(
    draft: &str,
    query: &MentionQuery,
    bot: &BotListItem,
) -> (String, GroupMentionSpan) {
    let prefix = &draft[..query.at_byte];
    let display = bot.display_name();
    let mention_token = format!("@{display}");
    let start_chars = prefix.encode_utf16().count();
    let end_chars = start_chars + mention_token.encode_utf16().count();
    let mut next = String::with_capacity(prefix.len() + mention_token.len() + 1);
    next.push_str(prefix);
    next.push_str(&mention_token);
    next.push(' ');
    let span = GroupMentionSpan {
        bot_id: bot.workspace_id.clone(),
        start: start_chars,
        end: end_chars,
    };
    (next, span)
}

/// Renders the borderless Frost v2 `@mention` picker popover above the group composer.
#[allow(clippy::too_many_arguments)]
pub fn mention_picker_popover(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    candidates: &[&BotListItem],
    coordinator_bot_id: Option<&str>,
    selected_index: usize,
    custom_avatars: &std::collections::HashMap<String, String>,
    on_select: Rc<dyn Fn(BotListItem)>,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let mut panel = view()
        .w(px(300.0))
        .p(px(6.0))
        .flex_col()
        .gap(px(2.0))
        .child(
            view().px(px(10.0)).py(px(5.0)).child(
                text(strings.group_mention_heading)
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.graphite_mute),
            ),
        );

    if candidates.is_empty() {
        panel = panel.child(
            view().px(px(10.0)).py(px(8.0)).child(
                text(strings.no_history)
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            ),
        );
        return popover(theme, Panel::Composer).child(panel);
    }

    let hover_bg = p.paper_hover;
    let ring = p.focus_ring;

    for (idx, bot) in candidates.iter().enumerate() {
        let is_selected = idx == selected_index.min(candidates.len().saturating_sub(1));
        let is_coord = coordinator_bot_id.is_some_and(|cid| cid == bot.workspace_id);
        let (exec_kind, manifest_id) = bot.effective_runtime();
        let role = bot
            .profile
            .role_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if bot.is_global() {
                strings.global_bot_identity
            } else {
                strings.group_member_badge
            });
        let bot_owned = (*bot).clone();
        let select_cb = Rc::clone(&on_select);
        let name = bot.display_name().to_owned();

        let mut row = view()
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(RADIUS_ROW))
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .cursor_pointer()
            .bg(if is_selected {
                p.control_fill
            } else {
                p.paper_raised.opacity(0.0)
            })
            .hover(move |s| s.bg(hover_bg))
            .focus_visible(move |s| {
                s.outline(px(2.0))
                    .outline_offset(px(1.0))
                    .outline_color(ring)
            })
            .on_press(move || select_cb(bot_owned.clone()))
            .label(format!("@{name}"))
            .child(bot_avatar_view(
                bot.avatar_spec(),
                custom_avatars.get(&bot.workspace_id).map(String::as_str),
                24.0,
                7.0,
                dark,
                bot.mood(),
                exec_kind,
                manifest_id,
                AvatarCornerMarker::None,
                p.paper_raised,
                p,
            ))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        text(name)
                            .text_size(px(FONT_SIZE_BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(p.graphite_base),
                    )
                    .child(
                        text(role.to_owned())
                            .text_size(px(FONT_SIZE_MICRO))
                            .truncate()
                            .text_color(p.graphite_soft),
                    ),
            );

        if is_coord {
            row = row.child(
                view()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(p.badge_neutral_bg)
                    .flex_shrink_0()
                    .child(
                        text(strings.group_coordinator_badge)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.badge_neutral_fg),
                    ),
            );
        }

        panel = panel.child(row);
    }

    popover(theme, Panel::Composer)
        .w(px(300.))
        .max_h(px(260.))
        .child(nsh_core::element::scroll().max_h(px(260.)).child(panel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::BotProfileSummary;

    fn sample_bot(id: &str, name: &str, role: &str) -> BotListItem {
        BotListItem {
            workspace_id: id.to_owned(),
            name: Some(name.to_owned()),
            profile: BotProfileSummary {
                display_name: name.to_owned(),
                role_summary: Some(role.to_owned()),
                ..BotProfileSummary::default()
            },
            ..BotListItem::default()
        }
    }

    #[test]
    fn extract_mention_query_handles_start_mid_sentence_and_completed_tokens() {
        assert_eq!(
            extract_mention_query("@"),
            Some(MentionQuery {
                at_byte: 0,
                query: String::new()
            })
        );
        assert_eq!(
            extract_mention_query("请帮忙看下 @架构"),
            Some(MentionQuery {
                at_byte: "请帮忙看下 ".len(),
                query: "架构".to_owned()
            })
        );
        // Email address should NOT trigger mention picker.
        assert_eq!(extract_mention_query("foo@example"), None);
        // Trailing space finishes the mention token.
        assert_eq!(extract_mention_query("@Peer 你好"), None);
    }

    #[test]
    fn filter_and_insert_mention_matches_prefix_and_pinyin_and_records_span() {
        let b1 = sample_bot("ws-peer", "Peer Core 架构师", "架构与核心协议");
        let b2 = sample_bot("ws-frost", "视觉巡检师", "双主题排版验收");
        let members = vec![&b1, &b2];

        let by_pinyin = filter_mention_candidates(&members, "jg");
        assert_eq!(by_pinyin.len(), 1);
        assert_eq!(by_pinyin[0].workspace_id, "ws-peer");

        let by_han = filter_mention_candidates(&members, "视觉");
        assert_eq!(by_han.len(), 1);
        assert_eq!(by_han[0].workspace_id, "ws-frost");

        let draft = "请 @sj";
        let q = extract_mention_query(draft).expect("query detected");
        let (next, span) = insert_mention(draft, &q, &b2);
        assert_eq!(next, "请 @视觉巡检师 ");
        assert_eq!(span.bot_id, "ws-frost");
        assert_eq!(span.start, 2);
        assert_eq!(span.end, 8);
    }
}

// An edit overlapping a mention invalidates the binding. Offsets on the
// untouched suffix shift by the UTF-16 length change, including surrogates.
pub(super) fn adjust_spans(spans: &mut Vec<GroupMentionSpan>, old: &str, new: &str) {
    if spans.is_empty() || old == new {
        return;
    }
    let a: Vec<_> = old.encode_utf16().collect();
    let b: Vec<_> = new.encode_utf16().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    spans.retain_mut(|span| {
        if span.end > a.len() || span.start >= span.end {
            return false;
        }
        if span.end <= prefix {
            return true;
        }
        if span.start < a.len() - suffix {
            return false;
        }
        span.start = b.len() - (a.len() - span.start);
        span.end = b.len() - (a.len() - span.end);
        true
    });
}

#[test]
fn edits_before_and_through_utf16_mentions() {
    let mut spans = vec![GroupMentionSpan {
        bot_id: "A".into(),
        start: 0,
        end: 2,
    }];
    adjust_spans(&mut spans, "@A", "😀 @A");
    assert_eq!((spans[0].start, spans[0].end), (3, 5));
    adjust_spans(&mut spans, "😀 @A", "😀 @B");
    assert!(spans.is_empty());
}
