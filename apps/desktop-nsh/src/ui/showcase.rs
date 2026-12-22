//! Frost v2 visual-ruler specimen page (`ShellViewMode::Showcase`) used for
//! 2x Retina visual QA (`wave1-cats-icons-paper-2x.png` & `wave1-cats-icons-obsidian-2x.png`):
//! - Band 1: All 8 cat coats × 8 themes × curated head/neck accessories + 5 moods
//!   + Execution Engine Badge iron-law matrix (`Peer Core` blank corner vs official external engines)
//! - Band 2: All 98 distinct `PeerIcon` crafted SVGs + 8 layered `CraftedObjectIcon` artworks
//!   + all 47 vendored official ACP runtime brand SVGs
//! - Band 3: Frost v2 atomic controls (segmented, choice strip, primary/secondary buttons,
//!   neutral switch & checkbox, status dot ladder).

#![forbid(unsafe_code)]

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::ui::{
    cat_avatar::{
        AvatarCornerMarker, BotAvatarSpec, CatBgTheme, CatCoat, CatHeadAccessory, CatMood,
        CatNeckAccessory, bot_avatar_view,
    },
    controls::{
        choice_strip, floating_card, frost_checkbox, frost_switch, icon_button, neutral_badge,
        primary_button, secondary_button, segmented_control, status_dot,
    },
    icons::{
        CraftedObjectKind, PeerIconName, RUNTIME_BRAND_SVGS, crafted_object_icon,
        executor_brand_icon, peer_icon, runtime_brand_label,
    },
    theme::{
        FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme, RADIUS_CHIP, RADIUS_ROW,
        StatusTone,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemoSegment {
    General,
    Engines,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemoChoice {
    Balanced,
    Strict,
    Autonomous,
}

struct EngineBadgeDemo {
    caption: &'static str,
    exec_kind: Option<&'static str>,
    manifest: Option<&'static str>,
    spec: BotAvatarSpec,
    is_global: bool,
}

/// Renders the complete single-viewport (`1280×860pt` / `2560×1720px`) visual specimen sheet.
pub fn showcase_view(theme: Signal<FrostTheme>) -> View {
    let demo_seg = signal(DemoSegment::General);
    let demo_choice = signal(DemoChoice::Balanced);
    let switch_on = signal(true);
    let switch_off = signal(false);
    let check_on = signal(true);
    let check_off = signal(false);

    view()
        .flex_1()
        .flex_col()
        .bg(move || theme.get().palette().chrome_canvas)
        .p(px(14.0))
        .gap(px(10.0))
        .child(super::tray::popover::sample_states(theme))
        .child(dynamic(move || {
            let t = theme.get();
            let p = t.palette();
            let dark = t.is_dark();

            // ── Band 1 Left: 8 Cat Coats × 5 Moods × Head/Neck Accessories ──
            let cats_card = floating_card(theme)
                .flex_1()
                .p(px(12.0))
                .flex_col()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("原版 SVG 猫猫引擎 · 8 毛色 × 5 表情 × 头颈配饰")
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(neutral_badge(theme, format!("双主题 · {}", t.label()))),
                )
                .child({
                    let samples: [(CatCoat, CatBgTheme, CatHeadAccessory, CatNeckAccessory); 8] = [
                        (
                            CatCoat::Silver,
                            CatBgTheme::Indigo,
                            CatHeadAccessory::None,
                            CatNeckAccessory::Moon,
                        ),
                        (
                            CatCoat::Calico,
                            CatBgTheme::Amber,
                            CatHeadAccessory::Glasses,
                            CatNeckAccessory::Bowtie,
                        ),
                        (
                            CatCoat::Ginger,
                            CatBgTheme::Coral,
                            CatHeadAccessory::Beret,
                            CatNeckAccessory::Scarf,
                        ),
                        (
                            CatCoat::Tuxedo,
                            CatBgTheme::Lavender,
                            CatHeadAccessory::Crown,
                            CatNeckAccessory::Cape,
                        ),
                        (
                            CatCoat::Siamese,
                            CatBgTheme::Mint,
                            CatHeadAccessory::Headphones,
                            CatNeckAccessory::None,
                        ),
                        (
                            CatCoat::Blue,
                            CatBgTheme::Aqua,
                            CatHeadAccessory::Beanie,
                            CatNeckAccessory::Sweater,
                        ),
                        (
                            CatCoat::Black,
                            CatBgTheme::Rose,
                            CatHeadAccessory::Vermeer,
                            CatNeckAccessory::Sailor,
                        ),
                        (
                            CatCoat::Ragdoll,
                            CatBgTheme::Stone,
                            CatHeadAccessory::Straw,
                            CatNeckAccessory::None,
                        ),
                    ];
                    let mut row = view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0));
                    for (coat, bg_theme, head, neck) in samples {
                        let spec = BotAvatarSpec {
                            coat,
                            theme: bg_theme,
                            head,
                            neck,
                        };
                        row = row.child(
                            view()
                                .flex_col()
                                .items_center()
                                .gap(px(5.0))
                                .child(bot_avatar_view(
                                    spec,
                                    None,
                                    52.0,
                                    14.0,
                                    dark,
                                    CatMood::Idle,
                                    Some("peer"),
                                    None,
                                    AvatarCornerMarker::None,
                                    p.paper_sheet,
                                    p,
                                ))
                                .child(
                                    text(coat.label_zh())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                ),
                        );
                    }
                    row
                })
                .child({
                    let mut row = view()
                        .pt(px(2.0))
                        .flex_row()
                        .items_center()
                        .gap(px(16.0))
                        .child(
                            text("5 态表情")
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_soft),
                        );
                    let base = BotAvatarSpec {
                        coat: CatCoat::Calico,
                        theme: CatBgTheme::Indigo,
                        head: CatHeadAccessory::None,
                        neck: CatNeckAccessory::None,
                    };
                    for &mood in CatMood::ALL {
                        row = row.child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(7.0))
                                .child(bot_avatar_view(
                                    base,
                                    None,
                                    40.0,
                                    RADIUS_ROW,
                                    dark,
                                    mood,
                                    Some("peer"),
                                    None,
                                    AvatarCornerMarker::None,
                                    p.paper_sheet,
                                    p,
                                ))
                                .child(
                                    text(mood.label_zh())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                ),
                        );
                    }
                    row
                });

            // ── Band 1 Right: External Engine Badge Iron Law (zero label truncation) ──
            let engines_card = floating_card(theme)
                .w(px(516.0))
                .flex_shrink_0()
                .p(px(12.0))
                .flex_col()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("右上角执行引擎徽章铁律")
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text("Peer Core 严格留白 · 仅外部引擎戴标")
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_soft),
                        ),
                )
                .child({
                    let entries = [
                        EngineBadgeDemo {
                            caption: "Peer Core · 留白",
                            exec_kind: Some("peer"),
                            manifest: None,
                            spec: BotAvatarSpec::global_peer(),
                            is_global: true,
                        },
                        EngineBadgeDemo {
                            caption: "Codex",
                            exec_kind: Some("codex"),
                            manifest: None,
                            spec: BotAvatarSpec {
                                coat: CatCoat::Calico,
                                theme: CatBgTheme::Amber,
                                head: CatHeadAccessory::Glasses,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                        EngineBadgeDemo {
                            caption: "Claude Code",
                            exec_kind: Some("claude_code"),
                            manifest: None,
                            spec: BotAvatarSpec {
                                coat: CatCoat::Ginger,
                                theme: CatBgTheme::Coral,
                                head: CatHeadAccessory::Beret,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                        EngineBadgeDemo {
                            caption: "OpenCode",
                            exec_kind: Some("acp"),
                            manifest: Some("opencode"),
                            spec: BotAvatarSpec {
                                coat: CatCoat::Siamese,
                                theme: CatBgTheme::Mint,
                                head: CatHeadAccessory::None,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                        EngineBadgeDemo {
                            caption: "Gemini CLI",
                            exec_kind: Some("acp"),
                            manifest: Some("gemini-cli"),
                            spec: BotAvatarSpec {
                                coat: CatCoat::Tuxedo,
                                theme: CatBgTheme::Lavender,
                                head: CatHeadAccessory::None,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                        EngineBadgeDemo {
                            caption: "Cursor",
                            exec_kind: Some("acp"),
                            manifest: Some("cursor"),
                            spec: BotAvatarSpec {
                                coat: CatCoat::Blue,
                                theme: CatBgTheme::Aqua,
                                head: CatHeadAccessory::None,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                        EngineBadgeDemo {
                            caption: "Kiro",
                            exec_kind: Some("acp"),
                            manifest: Some("kiro"),
                            spec: BotAvatarSpec {
                                coat: CatCoat::Black,
                                theme: CatBgTheme::Rose,
                                head: CatHeadAccessory::None,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                        EngineBadgeDemo {
                            caption: "Qwen Code",
                            exec_kind: Some("acp"),
                            manifest: Some("qwen-code"),
                            spec: BotAvatarSpec {
                                coat: CatCoat::Ragdoll,
                                theme: CatBgTheme::Stone,
                                head: CatHeadAccessory::None,
                                neck: CatNeckAccessory::None,
                            },
                            is_global: false,
                        },
                    ];

                    let mut top_row = view().flex_row().items_center().gap(px(6.0));
                    let mut bot_row = view().flex_row().items_center().gap(px(6.0));
                    for (idx, item) in entries.into_iter().enumerate() {
                        let tile = view()
                            .flex_1()
                            .py(px(7.0))
                            .px(px(4.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(p.paper_sunken)
                            .flex_col()
                            .items_center()
                            .gap(px(5.0))
                            .child(bot_avatar_view(
                                item.spec,
                                None,
                                38.0,
                                RADIUS_ROW,
                                dark,
                                CatMood::Idle,
                                item.exec_kind,
                                item.manifest,
                                if item.is_global {
                                    AvatarCornerMarker::GlobalStar
                                } else {
                                    AvatarCornerMarker::None
                                },
                                p.paper_sunken,
                                p,
                            ))
                            .child(
                                text(item.caption)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .whitespace_nowrap()
                                    .text_color(p.graphite_base),
                            );
                        if idx < 4 {
                            top_row = top_row.child(tile);
                        } else {
                            bot_row = bot_row.child(tile);
                        }
                    }

                    view().flex_col().gap(px(6.0)).child(top_row).child(bot_row)
                });

            // ── Band 2: All 98 PeerIcon SVGs + 8 CraftedObjectIcons + 47 Official Runtime Brand SVGs ──
            let icons_card = floating_card(theme)
                .flex_1()
                .p(px(14.0))
                .flex_col()
                .justify_between()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    text("98 枚 PeerIcon 精工 SVG 与 8 枚对象图标（0 Emoji · 0 字符替代）")
                                        .text_size(px(FONT_SIZE_TITLE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.graphite_base),
                                )
                                .child(
                                    text(format!(
                                        "{} 枚 PeerIcon · {} 枚对象图标 · {} 枚官方外部引擎 SVG",
                                        PeerIconName::DISTINCT.len(),
                                        CraftedObjectKind::ALL.len(),
                                        RUNTIME_BRAND_SVGS.len(),
                                    ))
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_soft),
                                ),
                        )
                        .child({
                            let mut grid = view().flex_row().flex_wrap().gap(px(6.0));
                            for &icon in PeerIconName::DISTINCT {
                                grid = grid.child(
                                    view()
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(p.paper_sunken)
                                        .items_center()
                                        .justify_center()
                                        .child(peer_icon(icon, 17.0, p.graphite_base)),
                                );
                            }
                            grid
                        }),
                )
                .child(
                    view()
                        .flex_col()
                        .gap(px(10.0))
                        .child({
                            let mut obj_row = view()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    text("对象图标")
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.graphite_soft),
                                );
                            for &kind in CraftedObjectKind::ALL {
                                obj_row = obj_row.child(
                                    view()
                                        .px(px(9.0))
                                        .py(px(5.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(p.paper_sunken)
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(crafted_object_icon(kind, 24.0, dark))
                                        .child(
                                            text(kind.label())
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(p.graphite_soft),
                                        ),
                                );
                            }
                            obj_row
                        })
                        .child({
                            let mut brand_row = view().flex_col().gap(px(6.0)).child(
                                text("47 枚原厂外部执行引擎品牌 SVG（assets/runtime-icons 独立自包含）")
                                    .text_size(px(FONT_SIZE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.graphite_soft),
                            );
                            let mut brand_grid = view().flex_row().flex_wrap().gap(px(6.0));
                            for &(brand_id, _) in RUNTIME_BRAND_SVGS {
                                brand_grid = brand_grid.child(
                                    view()
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(p.paper_sunken)
                                        .items_center()
                                        .justify_center()
                                        .child(executor_brand_icon(
                                            "acp",
                                            Some(brand_id),
                                            16.0,
                                            dark,
                                        )),
                                );
                            }
                            brand_row = brand_row.child(brand_grid);
                            brand_row
                        }),
                );

            // ── Band 3: Frost v2 Atomic Controls Specimen ──
            let controls_card = floating_card(theme)
                .p(px(12.0))
                .flex_col()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("基础控件总览 · 中性焦点环 · 石墨主按钮 · 无描边分段")
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(format!(
                                "内置引擎库：{} / {} / {}",
                                runtime_brand_label("peer"),
                                runtime_brand_label("codex"),
                                runtime_brand_label("claude-code"),
                            ))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(14.0))
                        .child(segmented_control(
                            theme,
                            demo_seg,
                            vec![
                                (DemoSegment::General, "常规".to_owned()),
                                (DemoSegment::Engines, "执行引擎".to_owned()),
                                (DemoSegment::Memory, "记忆与权限".to_owned()),
                            ],
                        ))
                        .child(choice_strip(
                            theme,
                            demo_choice,
                            vec![
                                (DemoChoice::Balanced, "平衡".to_owned()),
                                (DemoChoice::Strict, "审慎".to_owned()),
                                (DemoChoice::Autonomous, "自主".to_owned()),
                            ],
                        ))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(primary_button(
                                    theme,
                                    "确认执行",
                                    Some(PeerIconName::Check),
                                    || {},
                                ))
                                .child(secondary_button(
                                    theme,
                                    "查看证据",
                                    Some(PeerIconName::FileText),
                                    || {},
                                ))
                                .child(icon_button(
                                    theme,
                                    PeerIconName::Settings,
                                    15.0,
                                    32.0,
                                    "设置",
                                    || false,
                                    || {},
                                )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(16.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(18.0))
                                .child(frost_switch(theme, switch_on, "自动同步工作现场"))
                                .child(frost_switch(theme, switch_off, "静默后台运行"))
                                .child(frost_checkbox(theme, check_on, "开启原子写入证据链"))
                                .child(frost_checkbox(theme, check_off, "允许远程通知")),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(status_label(StatusTone::Success, "已完成", p))
                                .child(status_label(StatusTone::Running, "执行中", p))
                                .child(status_label(StatusTone::Warning, "等你确认", p))
                                .child(status_label(StatusTone::Error, "已受阻", p))
                                .child(status_label(StatusTone::Idle, "空闲", p)),
                        ),
                );

            view()
                .flex_1()
                .flex_col()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .gap(px(10.0))
                        .child(cats_card)
                        .child(engines_card),
                )
                .child(icons_card)
                .child(controls_card)
        }))
}

fn status_label(
    tone: StatusTone,
    caption: &'static str,
    p: crate::ui::theme::FrostPalette,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(status_dot(tone, 7.0, None, p))
        .child(
            text(caption)
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
        )
}
