//! 4-group 10-section Settings Center navigation (`224pt` fixed width, zero horizontal
//! dividers, keyword search filter, and 3 compatibility aliases per ADR 166 §4.2).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, input, scroll},
    geometry::px,
    prelude::*,
};

pub use crate::rpc::{SettingsSection, resolve_settings_section};
use crate::ui::{
    icons::{PeerIconName, peer_icon},
    theme::{
        FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme, RADIUS_CHIP,
        RADIUS_CONTROL, RADIUS_ROW, SETTINGS_NAV_WIDTH, TITLE_BAR_HEIGHT, TRAFFIC_LIGHTS_CLEARANCE,
    },
};

/// Navigation group descriptor for the 4 Settings Center categories.
#[derive(Debug, Clone)]
pub struct SettingsNavGroup {
    pub label: String,
    pub items: Vec<(SettingsSection, String)>,
}

type NavGroupSpec<'a> = (&'a str, &'a str, &'a [(SettingsSection, &'a str)]);

/// Returns the 4 Settings Center groups filtered by `query` (matching titles, IDs,
/// aliases `git`/`model`/`models`, and bilingual keywords).
pub fn filter_settings_groups(zh: bool, query: &str) -> Vec<SettingsNavGroup> {
    let needle = query.trim().to_ascii_lowercase();
    let specs: [NavGroupSpec<'static>; 4] = [
        (
            "个人",
            "Personal",
            &[
                (
                    SettingsSection::General,
                    "general git branch worktree language 通用 语言 工作树 分支 归档 历史",
                ),
                (
                    SettingsSection::Appearance,
                    "appearance theme paper obsidian glass font slider diff 外观 主题 玻璃 字号 滑块 差异",
                ),
                (
                    SettingsSection::Instructions,
                    "instructions personalization memory markdown rules 个性化 全局指示 记忆 规则",
                ),
                (
                    SettingsSection::Shortcuts,
                    "shortcuts keyboard hotkey binding 快捷键 绑定 冲突",
                ),
            ],
        ),
        (
            "AI",
            "AI",
            &[
                (
                    SettingsSection::Runtimes,
                    "runtimes engine codex claude gemini peer 执行引擎 运行时 安装 进程池 新建 默认 备选",
                ),
                (
                    SettingsSection::Providers,
                    "providers model models api key oauth pkce device budget billing 模型提供商 渠道 授权 预算 校准",
                ),
                (
                    SettingsSection::Usage,
                    "usage quota tokens cost heatmap attribution 使用统计 用量 额度 费用 热力图 归因",
                ),
            ],
        ),
        (
            "安全与连接",
            "Security & Connection",
            &[
                (
                    SettingsSection::Rules,
                    "rules security vault sandbox computer use emergency stop 权限 安全 沙箱 授权 急停 电脑操控",
                ),
                (
                    SettingsSection::Remote,
                    "remote mobile qr pairing relay lan device 移动端 远程访问 扫码 配对 中继 设备",
                ),
            ],
        ),
        (
            "应用",
            "App",
            &[(
                SettingsSection::Updates,
                "updates channel beta stable auto diagnostics export 更新 通道 诊断 导出 版本",
            )],
        ),
    ];

    let mut groups = Vec::new();
    for (g_zh, g_en, entries) in specs {
        let g_label = if zh { g_zh } else { g_en }.to_owned();
        let mut items = Vec::new();
        for &(sec, keywords) in entries {
            let lbl = sec.label(zh).to_owned();
            if needle.is_empty()
                || g_label.to_ascii_lowercase().contains(&needle)
                || lbl.to_ascii_lowercase().contains(&needle)
                || sec.id().contains(&needle)
                || keywords.to_ascii_lowercase().contains(&needle)
            {
                items.push((sec, lbl));
            }
        }
        if !items.is_empty() {
            groups.push(SettingsNavGroup {
                label: g_label,
                items,
            });
        }
    }
    groups
}

/// Renders the exact `224pt` left Settings Center navigation rail (transparent over
/// `chrome_canvas`, zero horizontal divider lines, borderless concave search box).
#[allow(clippy::too_many_arguments)]
pub fn settings_nav_sidebar(
    theme: Signal<FrostTheme>,
    zh: bool,
    active_section: Signal<SettingsSection>,
    search_query: Signal<String>,
    on_select: Rc<dyn Fn(SettingsSection)>,
    on_back: Rc<dyn Fn()>,
) -> View {
    let back_cb = Rc::clone(&on_back);

    view()
        .w(px(SETTINGS_NAV_WIDTH))
        .bg(move || crate::ui::surface_effects::panel_fill(theme.get(), false))
        .flex_shrink_0()
        .flex_col()
        .h_full()
        // macOS traffic-light clearance drag strip
        .child(
            view()
                .h(px(TITLE_BAR_HEIGHT))
                .pl(px(TRAFFIC_LIGHTS_CLEARANCE))
                .pr(px(12.0))
                .flex_row()
                .items_center()
                .window_drag(true)
                .child(
                    crate::ui::controls::peer_pressable(
                        theme,
                        if zh { "返回对话" } else { "Back" },
                        move || back_cb(),
                    )
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS_CHIP))
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(dynamic(move || {
                        peer_icon(
                            PeerIconName::Back,
                            15.0,
                            crate::ui::surface_effects::sidebar(theme.get()).graphite_soft,
                        )
                    }))
                    .child(
                        text(if zh { "设置" } else { "Settings" })
                            .text_size(px(FONT_SIZE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                crate::ui::surface_effects::sidebar(theme.get()).graphite_base
                            }),
                    ),
                ),
        )
        // Borderless concave search box
        .child(
            view().px(px(12.0)).pb(px(10.0)).child(
                view()
                    .w_full()
                    .h(px(32.0))
                    .px(px(9.0))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(move || crate::ui::surface_effects::sidebar(theme.get()).control_fill)
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(dynamic(move || {
                        peer_icon(
                            PeerIconName::Search,
                            14.0,
                            crate::ui::surface_effects::sidebar(theme.get()).graphite_soft,
                        )
                    }))
                    .child(
                        input()
                            .flex_1()
                            .min_w_0()
                            .h(px(28.0))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || {
                                crate::ui::surface_effects::sidebar(theme.get()).graphite_base
                            })
                            .placeholder(if zh {
                                "搜索设置项…"
                            } else {
                                "Search settings…"
                            })
                            .placeholder_color(move || {
                                crate::ui::surface_effects::sidebar(theme.get()).input_placeholder
                            })
                            .caret_color(move || {
                                crate::ui::surface_effects::sidebar(theme.get()).graphite_base
                            })
                            .value(move || search_query.get())
                            .on_change(move |v: &str| search_query.set(v.to_owned()))
                            .label(if zh {
                                "搜索设置"
                            } else {
                                "Search settings"
                            }),
                    ),
            ),
        )
        // Scrollable 4-group 10-section list (zero horizontal rules)
        .child(
            scroll()
                .flex_1()
                .px(px(10.0))
                .pb(px(16.0))
                .child(dynamic(move || {
                    let q = search_query.get();
                    let current = active_section.get();
                    let groups = filter_settings_groups(zh, &q);
                    nsh_core::element::untracked(|| {
                        let mut col = view().w_full().flex_col().gap(px(16.0));

                        if groups.is_empty() {
                            return col.child(
                                view().px(px(10.0)).py(px(14.0)).child(
                                    text(if zh {
                                        "未找到匹配的设置项"
                                    } else {
                                        "No matching settings"
                                    })
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(move || {
                                        crate::ui::surface_effects::sidebar(theme.get())
                                            .graphite_mute
                                    }),
                                ),
                            );
                        }

                        for grp in groups {
                            let mut grp_col = view().w_full().flex_col().gap(px(2.0)).child(
                                text(grp.label)
                                    .px(px(10.0))
                                    .pb(px(4.0))
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || {
                                        crate::ui::surface_effects::sidebar(theme.get())
                                            .graphite_fade
                                    }),
                            );
                            for (sec, label) in grp.items {
                                let is_active = sec == current;
                                let sel_cb = Rc::clone(&on_select);
                                grp_col = grp_col.child(
                                    crate::ui::controls::PeerSelectableRow::new(
                                        theme,
                                        crate::ui::controls::RowSurface::ChromeGlass,
                                        label.clone(),
                                    )
                                    .selected(is_active)
                                    .radius(RADIUS_ROW)
                                    .on_press(move || sel_cb(sec))
                                    .build()
                                    .h(px(32.0))
                                    .px(px(10.0))
                                    .flex_row()
                                    .items_center()
                                    .child(
                                        text(label)
                                            .text_size(px(FONT_SIZE_BODY))
                                            .font_weight(if is_active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .truncate()
                                            .text_color(move || {
                                                let pal = crate::ui::surface_effects::sidebar(
                                                    theme.get(),
                                                );
                                                if is_active {
                                                    pal.graphite_base
                                                } else {
                                                    pal.graphite_soft
                                                }
                                            }),
                                    ),
                                );
                            }
                            col = col.child(grp_col);
                        }
                        col
                    })
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_navigation_exposes_exact_10_sections_and_resolves_4_aliases() {
        assert_eq!(
            resolve_settings_section("routing"),
            (SettingsSection::Runtimes, false)
        );
        assert_eq!(SettingsSection::ALL.len(), 10);
        let groups = filter_settings_groups(true, "");
        assert_eq!(groups.len(), 4);
        let total_items: usize = groups.iter().map(|g| g.items.len()).sum();
        assert_eq!(total_items, 10);

        assert_eq!(
            resolve_settings_section("git"),
            (SettingsSection::General, true)
        );
        assert_eq!(
            resolve_settings_section("model"),
            (SettingsSection::Providers, false)
        );
        assert_eq!(
            resolve_settings_section("models"),
            (SettingsSection::Providers, false)
        );
        for &sec in SettingsSection::ALL {
            assert_eq!(resolve_settings_section(sec.id()), (sec, false));
        }
    }
}
