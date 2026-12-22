//! `Cmd+K` / `Ctrl+K` Global Search Command Palette (`ConversationSearchPalette` + Settings
//! & Cross-Corpus Jump):
//! - Borderless Frost v2 floating `popover_card` with concave search field;
//! - Instant live filtering across Bots, Groups, Matters, Messages, Memories, Pages, and
//!   all 11 Settings Center sections (including the 3 aliases `git`, `model`, `models`);
//! - Full keyboard navigation (`ArrowUp`, `ArrowDown`, `Enter`, `Escape`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, input, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{GlobalSearchCategory, GlobalSearchHit, SettingsSection, resolve_settings_section},
    state::RuntimeSnapshot,
    ui::{
        controls::{icon_button, neutral_badge},
        i18n::Locale,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CONTROL,
            RADIUS_PANEL, RADIUS_ROW,
        },
    },
};

/// Action emitted when the user presses `Enter` or clicks a search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchJumpAction {
    Message(String, String),
    Bot(String),
    Group(String),
    Matter {
        workspace_id: String,
        matter_id: String,
    },
    Settings {
        section: SettingsSection,
        locate_git: bool,
    },
}

/// Builds a ranked, instant cross-corpus search result list from the live `RuntimeSnapshot`.
pub fn build_global_search_hits(
    snap: &RuntimeSnapshot,
    query: &str,
    locale: Locale,
) -> Vec<GlobalSearchHit> {
    let zh = locale.is_zh();
    let needle = query.trim().to_ascii_lowercase();
    let mut hits: Vec<GlobalSearchHit> = Vec::new();

    // Direct alias resolution (`git`, `model`, `models`)
    if matches!(needle.as_str(), "git" | "model" | "models") {
        let (sec, locate_git) = resolve_settings_section(&needle);
        hits.push(GlobalSearchHit {
            id: format!("settings-alias-{needle}"),
            category: GlobalSearchCategory::Settings,
            title: format!("{} ({})", sec.label(zh), needle),
            subtitle: if locate_git {
                if zh {
                    "设置中心 · Git 分支"
                } else {
                    "Settings · alias match"
                }
                .to_owned()
            } else if zh {
                "设置中心 · 模型提供商".to_owned()
            } else {
                "Settings · Model Providers".to_owned()
            },
            target_workspace_id: None,
            target_group_id: None,
            target_matter_id: None,
            target_settings_section: Some(needle.clone()),
        });
    }

    // Bots
    for bot in &snap.bots {
        let name = bot.display_name();
        let role = bot.profile.role_summary.as_deref().unwrap_or("");
        if needle.is_empty()
            || name.to_ascii_lowercase().contains(&needle)
            || role.to_ascii_lowercase().contains(&needle)
            || bot.path.to_ascii_lowercase().contains(&needle)
        {
            hits.push(GlobalSearchHit {
                id: format!("bot:{}", bot.workspace_id),
                category: GlobalSearchCategory::Bot,
                title: name.to_owned(),
                subtitle: if !role.is_empty() {
                    role.to_owned()
                } else {
                    bot.path.clone()
                },
                target_workspace_id: Some(bot.workspace_id.clone()),
                target_group_id: None,
                target_matter_id: None,
                target_settings_section: None,
            });
        }
    }

    // Group chats
    for grp in &snap.groups {
        let title = grp.display_title();
        let desc = grp.meta.description.as_deref().unwrap_or("");
        if needle.is_empty()
            || title.to_ascii_lowercase().contains(&needle)
            || desc.to_ascii_lowercase().contains(&needle)
        {
            hits.push(GlobalSearchHit {
                id: format!("group:{}", grp.meta.id),
                category: GlobalSearchCategory::Group,
                title: title.to_owned(),
                subtitle: if !desc.is_empty() {
                    desc.to_owned()
                } else if zh {
                    format!("{} 位成员群聊", grp.meta.member_bot_ids.len())
                } else {
                    format!("{} member group", grp.meta.member_bot_ids.len())
                },
                target_workspace_id: None,
                target_group_id: Some(grp.meta.id.clone()),
                target_matter_id: None,
                target_settings_section: None,
            });
        }
    }

    // Matters across projections
    for (ws_id, proj) in &snap.projections {
        for item in &proj.items {
            let title = item.display_title(locale);
            let badge = item.authoritative_badge(locale);
            if needle.is_empty()
                || title.to_ascii_lowercase().contains(&needle)
                || item.matter_id.to_ascii_lowercase().contains(&needle)
                || badge.to_ascii_lowercase().contains(&needle)
            {
                hits.push(GlobalSearchHit {
                    id: format!("matter:{ws_id}:{}", item.matter_id),
                    category: GlobalSearchCategory::Matter,
                    title: title.to_owned(),
                    subtitle: item
                        .number
                        .map(|n| format!("#{n} · {badge}"))
                        .unwrap_or_else(|| badge.to_owned()),
                    target_workspace_id: Some(ws_id.clone()),
                    target_group_id: None,
                    target_matter_id: Some(item.matter_id.clone()),
                    target_settings_section: None,
                });
            }
        }
    }

    // Messages
    if !needle.is_empty() {
        for (ws_id, conv) in &snap.conversations {
            if !snap.bots.iter().any(|b| b.workspace_id == *ws_id) {
                continue;
            }
            for msg in &conv.messages {
                if msg.content.to_ascii_lowercase().contains(&needle) {
                    let excerpt: String = msg.content.chars().take(72).collect();
                    hits.push(GlobalSearchHit {
                        id: format!("msg:{ws_id}:{}", msg.id),
                        category: GlobalSearchCategory::Message,
                        title: excerpt,
                        subtitle: format!(
                            "{} · {}",
                            if zh {
                                "已加载消息"
                            } else {
                                "Loaded messages"
                            },
                            msg.timestamp_label
                        ),
                        target_workspace_id: Some(ws_id.clone()),
                        target_group_id: None,
                        target_matter_id: None,
                        target_settings_section: None,
                    });
                }
            }
        }
    }

    // Memories
    for (ws_id, mem_state) in &snap.bot_memories {
        for mem in &mem_state.items {
            if !needle.is_empty()
                && (mem.title.to_ascii_lowercase().contains(&needle)
                    || mem.excerpt.to_ascii_lowercase().contains(&needle))
            {
                hits.push(GlobalSearchHit {
                    id: format!("mem:{ws_id}:{}", mem.id),
                    category: GlobalSearchCategory::Memory,
                    title: mem.title.clone(),
                    subtitle: format!("{} · {}", mem.source_file, mem.excerpt),
                    target_workspace_id: Some(ws_id.clone()),
                    target_group_id: None,
                    target_matter_id: None,
                    target_settings_section: None,
                });
            }
        }
    }

    // Pages
    for (ws_id, wb) in &snap.workbench_workspaces {
        for page in &wb.pages {
            if !needle.is_empty() && page.title.to_ascii_lowercase().contains(&needle) {
                hits.push(GlobalSearchHit {
                    id: format!("page:{ws_id}:{}", page.id),
                    category: GlobalSearchCategory::Page,
                    title: page.title.clone(),
                    subtitle: format!("Page · r{}", page.revision),
                    target_workspace_id: Some(ws_id.clone()),
                    target_group_id: None,
                    target_matter_id: None,
                    target_settings_section: None,
                });
            }
        }
    }

    // All 11 Settings sections
    for &sec in SettingsSection::ALL {
        let lbl = sec.label(zh);
        if needle.is_empty()
            || lbl.to_ascii_lowercase().contains(&needle)
            || sec.id().contains(&needle)
        {
            hits.push(GlobalSearchHit {
                id: format!("settings:{}", sec.id()),
                category: GlobalSearchCategory::Settings,
                title: lbl.to_owned(),
                subtitle: if zh {
                    "设置中心".to_owned()
                } else {
                    "Settings".to_owned()
                },
                target_workspace_id: None,
                target_group_id: None,
                target_matter_id: None,
                target_settings_section: Some(sec.id().to_owned()),
            });
        }
    }

    hits.truncate(24);
    hits
}

/// Converts a selected [`GlobalSearchHit`] into a concrete [`SearchJumpAction`].
pub fn hit_to_jump_action(hit: &GlobalSearchHit) -> Option<SearchJumpAction> {
    if hit.category == GlobalSearchCategory::Message {
        let ws = hit.target_workspace_id.as_ref()?;
        return Some(SearchJumpAction::Message(
            ws.clone(),
            hit.id.strip_prefix(&format!("msg:{ws}:"))?.into(),
        ));
    }
    if let Some(ref sec_raw) = hit.target_settings_section {
        let (section, locate_git) = resolve_settings_section(sec_raw);
        return Some(SearchJumpAction::Settings {
            section,
            locate_git,
        });
    }
    if let Some(ref gid) = hit.target_group_id {
        return Some(SearchJumpAction::Group(gid.clone()));
    }
    if let (Some(ws), Some(mid)) = (&hit.target_workspace_id, &hit.target_matter_id) {
        return Some(SearchJumpAction::Matter {
            workspace_id: ws.clone(),
            matter_id: mid.clone(),
        });
    }
    hit.target_workspace_id
        .as_ref()
        .map(|ws| SearchJumpAction::Bot(ws.clone()))
}

fn category_label(cat: GlobalSearchCategory, zh: bool) -> &'static str {
    match (cat, zh) {
        (GlobalSearchCategory::Bot, true) => "机器人",
        (GlobalSearchCategory::Bot, false) => "Bot",
        (GlobalSearchCategory::Group, true) => "群聊",
        (GlobalSearchCategory::Group, false) => "Group",
        (GlobalSearchCategory::Matter, true) => "任务书",
        (GlobalSearchCategory::Matter, false) => "Matter",
        (GlobalSearchCategory::Message, true) => "消息",
        (GlobalSearchCategory::Message, false) => "Message",
        (GlobalSearchCategory::Memory, true) => "记忆",
        (GlobalSearchCategory::Memory, false) => "Memory",
        (GlobalSearchCategory::Page, true) => "页面",
        (GlobalSearchCategory::Page, false) => "Page",
        (GlobalSearchCategory::Settings, true) => "设置",
        (GlobalSearchCategory::Settings, false) => "Settings",
    }
}

fn category_icon(cat: GlobalSearchCategory) -> PeerIconName {
    match cat {
        GlobalSearchCategory::Bot => PeerIconName::AgentOrbit,
        GlobalSearchCategory::Group => PeerIconName::Users,
        GlobalSearchCategory::Matter => PeerIconName::ListPanel,
        GlobalSearchCategory::Message => PeerIconName::Reply,
        GlobalSearchCategory::Memory => PeerIconName::Brain,
        GlobalSearchCategory::Page => PeerIconName::FileText,
        GlobalSearchCategory::Settings => PeerIconName::Settings,
    }
}

/// Renders the borderless Frost v2 `Cmd+K` Global Search Command Palette overlay.
pub fn global_search_modal_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    on_jump: Rc<dyn Fn(SearchJumpAction)>,
    on_close: Rc<dyn Fn()>,
) -> AnyElement {
    let query_sig = signal(String::new());
    let active_idx = signal(0usize);

    let p = crate::ui::surface_effects::panel_palette(
        theme.get(),
        crate::ui::surface_effects::Panel::Search,
    );
    let zh = Locale::from_code(&snapshot.with_untracked(|s| s.locale.clone())).is_zh();
    let close_bg = Rc::clone(&on_close);
    let close_x = Rc::clone(&on_close);
    let close_key = Rc::clone(&on_close);
    let jump_key = Rc::clone(&on_jump);
    let jump_click = Rc::clone(&on_jump);
    let close_click = Rc::clone(&on_close);

    use crate::ui::surface_effects::{Panel, popover};
    let palette_card = popover(theme, Panel::Search)
        .w(px(580.0))
        .h(move || px(496_f32.min(nsh_core::element::window().height.0 - 100.)))
        .rounded(px(RADIUS_PANEL))
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .on_key_down(move |ev: &KeyEvent| {
            if !presence.interactive.get_untracked() {
                return;
            }
            let snap = snapshot.get_untracked();
            let loc = Locale::from_code(&snap.locale);
            let hits = build_global_search_hits(&snap, &query_sig.get_untracked(), loc);
            match ev.key.as_str() {
                "Escape" => close_key(),
                "ArrowDown" => {
                    if !hits.is_empty() {
                        let next = (active_idx.get_untracked() + 1) % hits.len();
                        active_idx.set(next);
                    }
                }
                "ArrowUp" => {
                    if !hits.is_empty() {
                        let cur = active_idx.get_untracked();
                        let prev = if cur == 0 { hits.len() - 1 } else { cur - 1 };
                        active_idx.set(prev);
                    }
                }
                "Enter" => {
                    let idx = active_idx.get_untracked().min(hits.len().saturating_sub(1));
                    if let Some(hit) = hits.get(idx)
                        && let Some(act) = hit_to_jump_action(hit)
                    {
                        jump_key(act);
                        close_key();
                    }
                }
                _ => {}
            }
        })
        // Top concave search input
        .child(
            view()
                .w_full()
                .h(px(38.0))
                .px(px(12.0))
                .rounded(px(RADIUS_CONTROL))
                .bg(p.control_fill)
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(peer_icon(PeerIconName::Search, 15.0, p.graphite_soft))
                .child(
                    input()
                        .flex_1()
                        .min_w_0()
                        .h(px(32.0))
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_base)
                        .placeholder(if zh {
                            "搜索机器人、群聊、任务书、已加载消息、记忆、页面或设置项…"
                        } else {
                            "Search bots, groups, matters, loaded messages, memories, pages, or settings…"
                        })
                        .placeholder_color(p.graphite_mute)
                        .caret_color(p.graphite_base)
                        .focus_visible(|s| s.outline(px(0.)))
                        .value(move || query_sig.get())
                        .on_change(move |v: &str| {
                            query_sig.set(v.to_owned());
                            active_idx.set(0);
                        })
                        .label(if zh {
                            "全局检索输入框"
                        } else {
                            "Global search input"
                        }),
                )
                .child(icon_button(
                    theme,
                    PeerIconName::Close,
                    13.0,
                    26.0,
                    if zh { "关闭搜索" } else { "Close search" },
                    || false,
                    move || close_x(),
                )),
        )
        // Scrollable results list
        .child(
            scroll()
                .flex_1()
                .max_h(px(390.0))
                .w_full()
                .child(dynamic(move || {
                    let pal = crate::ui::surface_effects::panel_palette(
                        theme.get(),
                        crate::ui::surface_effects::Panel::Search,
                    );
                    let snap = snapshot.get();
                    let loc = Locale::from_code(&snap.locale);
                    let is_zh = loc.is_zh();
                    let q = query_sig.get();
                    let hits = build_global_search_hits(&snap, &q, loc);
                    let cur_idx = active_idx.get().min(hits.len().saturating_sub(1));

                    if hits.is_empty() {
                        return view().w_full().py(px(28.0)).items_center().child(
                            text(if is_zh {
                                "未找到匹配内容"
                            } else {
                                "No matching results"
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_mute),
                        );
                    }

                    let mut col = view().w_full().flex_col().gap(px(2.0));
                    for (idx, hit) in hits.iter().enumerate() {
                        let is_active = idx == cur_idx;
                        let hover_bg = pal.menu_item_hover;
                        let jump_cb = Rc::clone(&jump_click);
                        let close_cb = Rc::clone(&close_click);
                        let action_opt = hit_to_jump_action(hit);

                        col = col.child(
                            view()
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded(px(RADIUS_ROW))
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .cursor_pointer()
                                .bg(if is_active {
                                    pal.control_fill
                                } else {
                                    pal.paper_raised.opacity(0.0)
                                })
                                .hover(move |s| s.bg(hover_bg))
                                .on_press(move || {
                                    if let Some(ref act) = action_opt {
                                        jump_cb(act.clone());
                                        close_cb();
                                    }
                                })
                                .label(hit.title.clone())
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(9.0))
                                        .min_w_0()
                                        .flex_1()
                                        .child(peer_icon(
                                            category_icon(hit.category),
                                            14.0,
                                            pal.graphite_soft,
                                        ))
                                        .child(
                                            view()
                                                .flex_col()
                                                .min_w_0()
                                                .flex_1()
                                                .gap(px(2.0))
                                                .child(
                                                    text(hit.title.clone())
                                                        .text_size(px(FONT_SIZE_BODY))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .truncate()
                                                        .text_color(pal.graphite_base),
                                                )
                                                .child(
                                                    text(hit.subtitle.clone())
                                                        .text_size(px(FONT_SIZE_MICRO))
                                                        .truncate()
                                                        .text_color(pal.graphite_soft),
                                                ),
                                        ),
                                )
                                .child(neutral_badge(theme, category_label(hit.category, is_zh))),
                        );
                    }
                    col
                })),
        )
        // Footer keyboard hint
        .child(
            view()
                .w_full()
                .px(px(6.0))
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if zh {
                        "上下键选择 · Enter 立即跳转 · Esc 关闭"
                    } else {
                        "Up/Down to navigate · Enter to jump · Esc to close"
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_fade),
                )
                .child(neutral_badge(theme, "Cmd+K")),
        );

    overlay()
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .bg(p.modal_scrim)
                        .bind_opacity(&presence.scrim)
                        .pointer_events(nsh_core::PointerEvents::None),
                )
                .items_center()
                .pt(px(96.0))
                .on_press(move || close_bg())
                .child(presence.bind(view().on_press(|| {}).child(palette_card))),
        )
        .into_element()
}
