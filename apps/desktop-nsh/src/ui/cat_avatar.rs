//! Byte-identical pure-Rust port of the Peer Agent original SVG Cat Avatar engine:
//! - `apps/desktop/renderer/src/project-agent/BotAvatar.tsx`
//! - `apps/desktop/renderer/src/project-agent/botCatParts.ts`
//! - `apps/desktop/renderer/src/project-agent/CatAccessoryArtwork.tsx`
//! - `apps/desktop/renderer/src/project-agent/botChannelBadge.ts`
//! - `crates/peer-project-agent/src/profile.rs` (`generate_avatar`, `resolve_legacy_avatar_shape`)
//!
//! Preserves exact `viewBox="0 0 100 100"`, `CAT_INK = "#241F1E"`, tilted head
//! `translate(-8, 12) rotate(19 42 62)`, independent frame-edge paw `rotate(19 75 91)`,
//! all 8 coats × 8 light/dark soft-pastel themes × 5 moods × 8 head & 7 neck accessories,
//! custom uploaded image support, and the strict top-right external execution engine
//! badge rule (`Peer Core` stays strictly blank; LLM provider marks never appear).

#![forbid(unsafe_code)]

use std::{
    collections::VecDeque,
    sync::{OnceLock, RwLock},
};

use nsh_core::{
    color::{Hsla, rgb},
    element::{ImageSrc, View, image, svg},
    geometry::px,
    prelude::*,
};

use crate::ui::{
    icons::{PeerIconName, executor_brand_icon, peer_icon, resolve_runtime_brand_id},
    theme::{FrostPalette, RADIUS_PILL, StatusTone},
};

/// Canonical outline ink shared across every cat breed, paw, and accessory.
pub const CAT_INK: &str = "#241F1E";

const BOT_AVATAR_SHAPES: [&str; 8] = [
    "circle", "square", "triangle", "diamond", "hex", "pill", "star", "arch",
];

const BOT_AVATAR_COLORS: [&str; 8] = [
    "#6474e5", "#f36d63", "#f4ad45", "#61b68c", "#a884e5", "#e774ad", "#55bac7", "#a8a59f",
];

const LEGACY_ROTATION_ORDER: [&str; 8] = [
    "circle", "square", "pill", "arch", "hex", "diamond", "triangle", "star",
];

/// All 8 cat breeds (mapped 1:1 to protocol `BotAvatarShape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatCoat {
    Black,
    Calico,
    Ginger,
    Siamese,
    Blue,
    Tuxedo,
    Ragdoll,
    Silver,
}

impl CatCoat {
    /// Picker order from `botCatParts.ts#CAT_COAT_PICKER_ORDER`.
    pub const ALL: &'static [CatCoat] = &[
        Self::Calico,
        Self::Ginger,
        Self::Tuxedo,
        Self::Siamese,
        Self::Blue,
        Self::Black,
        Self::Ragdoll,
        Self::Silver,
    ];

    pub const fn shape_key(self) -> &'static str {
        match self {
            Self::Black => "circle",
            Self::Calico => "square",
            Self::Ginger => "pill",
            Self::Siamese => "arch",
            Self::Blue => "hex",
            Self::Tuxedo => "diamond",
            Self::Ragdoll => "triangle",
            Self::Silver => "star",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::Calico => "calico",
            Self::Ginger => "ginger",
            Self::Siamese => "siamese",
            Self::Blue => "blue",
            Self::Tuxedo => "tuxedo",
            Self::Ragdoll => "ragdoll",
            Self::Silver => "silver",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Black => "玄猫",
            Self::Calico => "三花",
            Self::Ginger => "橘猫",
            Self::Siamese => "暹罗",
            Self::Blue => "蓝猫",
            Self::Tuxedo => "奶牛",
            Self::Ragdoll => "布偶",
            Self::Silver => "银渐层",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Black => "Black",
            Self::Calico => "Calico",
            Self::Ginger => "Ginger",
            Self::Siamese => "Siamese",
            Self::Blue => "Blue",
            Self::Tuxedo => "Tuxedo",
            Self::Ragdoll => "Ragdoll",
            Self::Silver => "Silver",
        }
    }

    pub fn from_shape_or_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "circle" | "black" => Some(Self::Black),
            "square" | "calico" => Some(Self::Calico),
            "pill" | "ginger" => Some(Self::Ginger),
            "arch" | "siamese" => Some(Self::Siamese),
            "hex" | "blue" => Some(Self::Blue),
            "diamond" | "tuxedo" => Some(Self::Tuxedo),
            "triangle" | "ragdoll" => Some(Self::Ragdoll),
            "star" | "silver" => Some(Self::Silver),
            _ => None,
        }
    }

    pub const fn spec(self) -> CatCoatSpec {
        match self {
            Self::Black => CatCoatSpec {
                fur: "#2E2F36",
                ear_in: "#D98E9B",
                cheek: "#E28A9B",
                nose: "#E895A3",
                iris: Some("#F6C744"),
                left_ear: None,
                right_ear: None,
                paw: None,
                mouth: Some("#E8DCE0"),
                whiskers: Some("#8A8C99"),
            },
            Self::Calico => CatCoatSpec {
                fur: "#FFFDF8",
                ear_in: "#F8B4B4",
                cheek: "#F9A8A8",
                nose: "#E88585",
                iris: None,
                left_ear: Some("#F4A259"),
                right_ear: Some("#3D3A3E"),
                paw: None,
                mouth: None,
                whiskers: None,
            },
            Self::Ginger => CatCoatSpec {
                fur: "#F4A45B",
                ear_in: "#F7B7A3",
                cheek: "#F28A72",
                nose: "#D96B59",
                iris: None,
                left_ear: None,
                right_ear: None,
                paw: None,
                mouth: None,
                whiskers: None,
            },
            Self::Siamese => CatCoatSpec {
                fur: "#F5E9D6",
                ear_in: "#C79B8E",
                cheek: "#E8A598",
                nose: "#3C2E29",
                iris: Some("#4FA3E3"),
                left_ear: Some("#594740"),
                right_ear: Some("#594740"),
                paw: None,
                mouth: None,
                whiskers: None,
            },
            Self::Blue => CatCoatSpec {
                fur: "#8D99AE",
                ear_in: "#E6A8B2",
                cheek: "#ECA6AE",
                nose: "#565D6D",
                iris: Some("#E39B2D"),
                left_ear: None,
                right_ear: None,
                paw: None,
                mouth: None,
                whiskers: None,
            },
            Self::Tuxedo => CatCoatSpec {
                fur: "#363840",
                ear_in: "#F2A9B0",
                cheek: "#F5A3AC",
                nose: "#EB8B95",
                iris: None,
                left_ear: None,
                right_ear: None,
                paw: Some("#FFFDF9"),
                mouth: None,
                whiskers: None,
            },
            Self::Ragdoll => CatCoatSpec {
                fur: "#FDFBF7",
                ear_in: "#E5B0B8",
                cheek: "#ECAAB0",
                nose: "#D98B98",
                iris: Some("#5FA8D3"),
                left_ear: Some("#7C7480"),
                right_ear: Some("#7C7480"),
                paw: None,
                mouth: None,
                whiskers: None,
            },
            Self::Silver => CatCoatSpec {
                fur: "#DCE2E8",
                ear_in: "#EDBEC8",
                cheek: "#ECA6AE",
                nose: "#CF8396",
                iris: Some("#49A078"),
                left_ear: None,
                right_ear: None,
                paw: None,
                mouth: None,
                whiskers: None,
            },
        }
    }
}

/// Exact hex color spec per cat breed (`botCatParts.ts#CAT_COATS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatCoatSpec {
    pub fur: &'static str,
    pub ear_in: &'static str,
    pub cheek: &'static str,
    pub nose: &'static str,
    pub iris: Option<&'static str>,
    pub left_ear: Option<&'static str>,
    pub right_ear: Option<&'static str>,
    pub paw: Option<&'static str>,
    pub mouth: Option<&'static str>,
    pub whiskers: Option<&'static str>,
}

/// All 8 soft-pastel light/dark avatar backdrops (`botCatParts.ts#CAT_THEMES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CatBgTheme {
    #[default]
    Indigo,
    Coral,
    Amber,
    Mint,
    Lavender,
    Rose,
    Aqua,
    Stone,
}

impl CatBgTheme {
    pub const ALL: &'static [CatBgTheme] = &[
        Self::Indigo,
        Self::Coral,
        Self::Amber,
        Self::Mint,
        Self::Lavender,
        Self::Rose,
        Self::Aqua,
        Self::Stone,
    ];

    pub const fn color_key(self) -> &'static str {
        match self {
            Self::Indigo => "#6474e5",
            Self::Coral => "#f36d63",
            Self::Amber => "#f4ad45",
            Self::Mint => "#61b68c",
            Self::Lavender => "#a884e5",
            Self::Rose => "#e774ad",
            Self::Aqua => "#55bac7",
            Self::Stone => "#a8a59f",
        }
    }

    pub const fn accent(self) -> &'static str {
        match self {
            Self::Indigo => "#5b7cfa",
            Self::Coral => "#f06a5c",
            Self::Amber => "#f2a93b",
            Self::Mint => "#5ab885",
            Self::Lavender => "#a47cf0",
            Self::Rose => "#ea72a5",
            Self::Aqua => "#55bac7",
            Self::Stone => "#9e9b93",
        }
    }

    pub const fn bg_light(self) -> &'static str {
        match self {
            Self::Indigo => "#DFE8FF",
            Self::Coral => "#FFE3DF",
            Self::Amber => "#FFF0D6",
            Self::Mint => "#DCF4E7",
            Self::Lavender => "#ECE2FF",
            Self::Rose => "#FFE0EE",
            Self::Aqua => "#DCF3F6",
            Self::Stone => "#ECEBE7",
        }
    }

    pub const fn bg_dark(self) -> &'static str {
        match self {
            Self::Indigo => "#243150",
            Self::Coral => "#482826",
            Self::Amber => "#45341E",
            Self::Mint => "#1F3B2E",
            Self::Lavender => "#34274B",
            Self::Rose => "#462535",
            Self::Aqua => "#1F373B",
            Self::Stone => "#30302E",
        }
    }

    pub const fn bg(self, dark: bool) -> &'static str {
        if dark {
            self.bg_dark()
        } else {
            self.bg_light()
        }
    }

    pub fn swatch_hsla(self) -> Hsla {
        let hex: u32 = match self {
            Self::Indigo => 0x5B7CFA,
            Self::Coral => 0xF06A5C,
            Self::Amber => 0xF2A93B,
            Self::Mint => 0x5AB885,
            Self::Lavender => 0xA47CF0,
            Self::Rose => 0xEA72A5,
            Self::Aqua => 0x55BAC7,
            Self::Stone => 0x9E9B93,
        };
        rgb(hex).into()
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Indigo, true) => "晴空蓝",
            (Self::Indigo, false) => "Indigo",
            (Self::Coral, true) => "珊瑚红",
            (Self::Coral, false) => "Coral",
            (Self::Amber, true) => "暖琥珀",
            (Self::Amber, false) => "Amber",
            (Self::Mint, true) => "薄荷青",
            (Self::Mint, false) => "Mint",
            (Self::Lavender, true) => "薰衣草",
            (Self::Lavender, false) => "Lavender",
            (Self::Rose, true) => "蔷薇粉",
            (Self::Rose, false) => "Rose",
            (Self::Aqua, true) => "海盐蓝",
            (Self::Aqua, false) => "Aqua",
            (Self::Stone, true) => "暖石炭",
            (Self::Stone, false) => "Stone",
        }
    }

    /// Resolves modern and legacy hex keys (`botCatParts.ts#resolveCatTheme`).
    pub fn from_color(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        let normalized = match lower.as_str() {
            "#2563eb" => "#6474e5",
            "#dc2626" => "#f36d63",
            "#d97706" => "#f4ad45",
            "#059669" => "#61b68c",
            "#7c3aed" => "#a884e5",
            "#db2777" => "#e774ad",
            "#0891b2" => "#55bac7",
            "#4b5563" => "#a8a59f",
            other => other,
        };
        match normalized {
            "#6474e5" => Self::Indigo,
            "#f36d63" => Self::Coral,
            "#f4ad45" => Self::Amber,
            "#61b68c" => Self::Mint,
            "#a884e5" => Self::Lavender,
            "#e774ad" => Self::Rose,
            "#55bac7" => Self::Aqua,
            "#a8a59f" => Self::Stone,
            _ => Self::Indigo,
        }
    }
}

/// Color names are accessible labels and hover text, not button captions.
pub(super) fn cat_theme_swatches(
    theme: Signal<super::theme::FrostTheme>,
    zh: bool,
    selected: CatBgTheme,
    on_select: impl Fn(CatBgTheme) + 'static,
) -> View {
    let on_select = std::rc::Rc::new(on_select);
    let p = theme.get().palette();
    let mut colors = view()
        .w_full()
        .min_w_0()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.));
    for (index, &color) in CatBgTheme::ALL.iter().enumerate() {
        let active = selected == color;
        let press = on_select.clone();
        let label = color.label(zh);
        let chip = view()
            .w(px(24.))
            .h(px(24.))
            .rounded(px(RADIUS_PILL))
            .items_center()
            .justify_center()
            .bg(color.swatch_hsla())
            .when(active, |v| {
                v.outline(px(2.))
                    .outline_offset(px(1.))
                    .outline_color(p.focus_ring)
                    .child(
                        peer_icon(PeerIconName::Check, 13., p.qr_bg).test_id("cat-color-selected"),
                    )
            });
        colors = colors.child(
            super::controls::peer_pressable(theme, label, move || press(color))
                .test_id(&format!("cat-color-{index}"))
                .accessibility_state(nsh_core::AccessibilityState {
                    selected: active,
                    ..Default::default()
                })
                .w(px(28.))
                .h(px(28.))
                .flex_shrink_0()
                .rounded(px(RADIUS_PILL))
                .items_center()
                .justify_center()
                .child(chip)
                .tooltip(
                    view()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(super::theme::RADIUS_SM))
                        .bg(move || theme.get().palette().paper_raised)
                        .child(
                            text(label)
                                .text_size(px(super::theme::FONT_SIZE_META))
                                .text_color(move || theme.get().palette().graphite_base),
                        ),
                ),
        );
    }
    colors
}

/// All 5 portrait expressions (`botAvatarState.ts` + `BotAvatar.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CatMood {
    #[default]
    Idle,
    Gaze,
    Alert,
    Smile,
    Asleep,
}

impl CatMood {
    pub const ALL: &'static [CatMood] = &[
        Self::Idle,
        Self::Gaze,
        Self::Alert,
        Self::Smile,
        Self::Asleep,
    ];

    pub const fn expression_attr(self) -> &'static str {
        match self {
            Self::Idle => "round",
            Self::Gaze => "gaze",
            Self::Alert => "alert",
            Self::Smile => "smile",
            Self::Asleep => "asleep",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Gaze => "专注",
            Self::Alert => "警觉",
            Self::Smile => "微笑",
            Self::Asleep => "小憩",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Gaze => "Gaze",
            Self::Alert => "Alert",
            Self::Smile => "Smile",
            Self::Asleep => "Asleep",
        }
    }

    /// Maps protocol `BotRowState` fields to exact portrait mood (`botAvatarState.ts#botAvatarMood`).
    pub fn from_bot_state(needs_you: u32, agent_status: Option<&str>, reply_arrived: bool) -> Self {
        if reply_arrived {
            return Self::Smile;
        }
        if needs_you > 0 {
            return Self::Alert;
        }
        match agent_status.unwrap_or("") {
            "error" | "waiting_provider" | "needs_you" => Self::Alert,
            "thinking" | "working" | "running" => Self::Gaze,
            "reply" => Self::Smile,
            "sleeping" | "paused" | "asleep" => Self::Asleep,
            _ => Self::Idle,
        }
    }
}

/// All 8 head accessories (`BOT_AVATAR_HEADS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CatHeadAccessory {
    #[default]
    None,
    Beret,
    Glasses,
    Beanie,
    Vermeer,
    Straw,
    Headphones,
    Crown,
}

impl CatHeadAccessory {
    pub const ALL: &'static [CatHeadAccessory] = &[
        Self::None,
        Self::Beret,
        Self::Glasses,
        Self::Beanie,
        Self::Vermeer,
        Self::Straw,
        Self::Headphones,
        Self::Crown,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Beret => "beret",
            Self::Glasses => "glasses",
            Self::Beanie => "beanie",
            Self::Vermeer => "vermeer",
            Self::Straw => "straw",
            Self::Headphones => "headphones",
            Self::Crown => "crown",
        }
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::None, true) => "无头饰",
            (Self::None, false) => "None",
            (Self::Beret, true) => "贝雷帽",
            (Self::Beret, false) => "Beret",
            (Self::Glasses, true) => "圆框眼镜",
            (Self::Glasses, false) => "Glasses",
            (Self::Beanie, true) => "毛线帽",
            (Self::Beanie, false) => "Beanie",
            (Self::Vermeer, true) => "珍珠耳环",
            (Self::Vermeer, false) => "Pearl",
            (Self::Straw, true) => "草帽",
            (Self::Straw, false) => "Straw",
            (Self::Headphones, true) => "头戴耳机",
            (Self::Headphones, false) => "Headphones",
            (Self::Crown, true) => "小皇冠",
            (Self::Crown, false) => "Crown",
        }
    }

    pub fn from_id(raw: Option<&str>) -> Self {
        match raw.unwrap_or("none").trim().to_ascii_lowercase().as_str() {
            "beret" => Self::Beret,
            "glasses" => Self::Glasses,
            "beanie" => Self::Beanie,
            "vermeer" => Self::Vermeer,
            "straw" => Self::Straw,
            "headphones" => Self::Headphones,
            "crown" => Self::Crown,
            _ => Self::None,
        }
    }
}

/// All 7 neck accessories (`BOT_AVATAR_NECKS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CatNeckAccessory {
    #[default]
    None,
    Bowtie,
    Scarf,
    Sweater,
    Moon,
    Sailor,
    Cape,
}

impl CatNeckAccessory {
    pub const ALL: &'static [CatNeckAccessory] = &[
        Self::None,
        Self::Bowtie,
        Self::Scarf,
        Self::Sweater,
        Self::Moon,
        Self::Sailor,
        Self::Cape,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Bowtie => "bowtie",
            Self::Scarf => "scarf",
            Self::Sweater => "sweater",
            Self::Moon => "moon",
            Self::Sailor => "sailor",
            Self::Cape => "cape",
        }
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::None, true) => "无颈饰",
            (Self::None, false) => "None",
            (Self::Bowtie, true) => "领结",
            (Self::Bowtie, false) => "Bowtie",
            (Self::Scarf, true) => "围巾",
            (Self::Scarf, false) => "Scarf",
            (Self::Sweater, true) => "毛衣",
            (Self::Sweater, false) => "Sweater",
            (Self::Moon, true) => "弯月项圈",
            (Self::Moon, false) => "Moon",
            (Self::Sailor, true) => "水手领",
            (Self::Sailor, false) => "Sailor",
            (Self::Cape, true) => "披风",
            (Self::Cape, false) => "Cape",
        }
    }

    pub fn from_id(raw: Option<&str>) -> Self {
        match raw.unwrap_or("none").trim().to_ascii_lowercase().as_str() {
            "bowtie" => Self::Bowtie,
            "scarf" => Self::Scarf,
            "sweater" => Self::Sweater,
            "moon" => Self::Moon,
            "sailor" => Self::Sailor,
            "cape" => Self::Cape,
            _ => Self::None,
        }
    }
}

/// Resolved cat avatar specification ready for deterministic SVG synthesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BotAvatarSpec {
    pub coat: CatCoat,
    pub theme: CatBgTheme,
    pub head: CatHeadAccessory,
    pub neck: CatNeckAccessory,
}

impl BotAvatarSpec {
    /// Canonical Global Peer lead cat (`crates/peer-project-agent/src/profile.rs:696`):
    /// Silver (`star`) coat on `#6474e5` (`#DFE8FF`/`#243150`) with golden crescent `Moon` collar.
    pub const fn global_peer() -> Self {
        Self {
            coat: CatCoat::Silver,
            theme: CatBgTheme::Indigo,
            head: CatHeadAccessory::None,
            neck: CatNeckAccessory::Moon,
        }
    }

    /// Deterministic fallback matching `generateAvatar(workspaceId)` (FNV-1a UTF-16).
    pub fn generated_for_key(workspace_id: &str) -> Self {
        let hash = fnv1a_utf16(workspace_id);
        let shape = BOT_AVATAR_SHAPES[(hash as usize) % BOT_AVATAR_SHAPES.len()];
        let color = BOT_AVATAR_COLORS[((hash >> 16) as usize) % BOT_AVATAR_COLORS.len()];
        Self {
            coat: CatCoat::from_shape_or_id(shape).unwrap_or(CatCoat::Black),
            theme: CatBgTheme::from_color(color),
            head: CatHeadAccessory::None,
            neck: CatNeckAccessory::None,
        }
    }

    /// Generates a fresh shuffled cat look distinct from `self` for `CatAvatarWorkshop`.
    pub fn shuffled(self, step: usize) -> Self {
        let coat_idx = CatCoat::ALL
            .iter()
            .position(|&c| c == self.coat)
            .unwrap_or(0);
        let head_idx = (step * 3 + 1) % CatHeadAccessory::ALL.len();
        let neck_idx = (step * 5 + 2) % CatNeckAccessory::ALL.len();
        Self {
            coat: CatCoat::ALL[(coat_idx + 1 + (step % 7)) % CatCoat::ALL.len()],
            theme: self.theme,
            head: CatHeadAccessory::ALL[head_idx],
            neck: CatNeckAccessory::ALL[neck_idx],
        }
    }

    /// Resolves a Core protocol generated avatar record with legacy variant rotation compatibility.
    pub fn from_generated_fields(
        shape: &str,
        color: &str,
        variant: Option<u32>,
        head: Option<&str>,
        neck: Option<&str>,
        workspace_id: &str,
    ) -> Self {
        let raw_shape = BOT_AVATAR_SHAPES
            .iter()
            .copied()
            .find(|&s| s.eq_ignore_ascii_case(shape))
            .unwrap_or("circle");
        let effective_shape = if variant.is_none() {
            let fallback_variant = (fnv1a_utf16(workspace_id) >> 8) % 32;
            resolve_legacy_avatar_shape(raw_shape, fallback_variant)
        } else {
            raw_shape
        };
        Self {
            coat: CatCoat::from_shape_or_id(effective_shape).unwrap_or(CatCoat::Black),
            theme: CatBgTheme::from_color(color),
            head: CatHeadAccessory::from_id(head),
            neck: CatNeckAccessory::from_id(neck),
        }
    }

    /// Converts this resolved spec back into the protocol [`crate::rpc::BotAvatarModel`].
    pub fn to_model(self) -> crate::rpc::BotAvatarModel {
        crate::rpc::BotAvatarModel::Generated {
            shape: self.coat.shape_key().to_owned(),
            color: self.theme.color_key().to_owned(),
            variant: Some(0),
            head: Some(self.head.id().to_owned()),
            neck: Some(self.neck.id().to_owned()),
            backdrop: Some(true),
        }
    }
}

/// Seven distinct coat × backdrop pairs rotated for newly hatched project Bots (Item #758).
/// Always avoids Global Peer's reserved `Silver` + `Indigo` combination.
pub const PROJECT_AVATAR_ROTATION: &[(CatCoat, CatBgTheme)] = &[
    (CatCoat::Calico, CatBgTheme::Aqua),
    (CatCoat::Black, CatBgTheme::Lavender),
    (CatCoat::Ginger, CatBgTheme::Amber),
    (CatCoat::Tuxedo, CatBgTheme::Mint),
    (CatCoat::Siamese, CatBgTheme::Rose),
    (CatCoat::Blue, CatBgTheme::Coral),
    (CatCoat::Ragdoll, CatBgTheme::Stone),
];

/// Assigns `count` visually distinct cat avatars for discovered projects, balancing
/// against existing bots and never colliding with Global Peer (`Silver` / `Indigo`).
pub fn assign_distinct_project_avatars(
    existing_bots: &[crate::rpc::BotListItem],
    count: usize,
) -> Vec<BotAvatarSpec> {
    let mut coat_counts: std::collections::HashMap<CatCoat, usize> =
        std::collections::HashMap::new();
    let mut theme_counts: std::collections::HashMap<CatBgTheme, usize> =
        std::collections::HashMap::new();
    // Reserve Global Peer's Silver + Indigo pair.
    *coat_counts.entry(CatCoat::Silver).or_insert(0) += 1;
    *theme_counts.entry(CatBgTheme::Indigo).or_insert(0) += 1;

    for bot in existing_bots {
        let spec = crate::rpc::types::BotPresentation::avatar_spec(bot);
        *coat_counts.entry(spec.coat).or_insert(0) += 1;
        *theme_counts.entry(spec.theme).or_insert(0) += 1;
    }

    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let (coat, theme) = PROJECT_AVATAR_ROTATION
            .iter()
            .enumerate()
            .min_by_key(|(idx, (c, t))| {
                (
                    coat_counts.get(c).copied().unwrap_or(0),
                    theme_counts.get(t).copied().unwrap_or(0),
                    *idx,
                )
            })
            .map(|(_, pair)| *pair)
            .unwrap_or((CatCoat::Calico, CatBgTheme::Aqua));
        *coat_counts.entry(coat).or_insert(0) += 1;
        *theme_counts.entry(theme).or_insert(0) += 1;
        out.push(BotAvatarSpec {
            coat,
            theme,
            head: CatHeadAccessory::None,
            neck: CatNeckAccessory::None,
        });
    }
    out
}

fn fnv1a_utf16(input: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for unit in input.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

fn resolve_legacy_avatar_shape(shape: &str, variant: u32) -> &'static str {
    let index = LEGACY_ROTATION_ORDER
        .iter()
        .position(|&item| item == shape)
        .unwrap_or(0);
    LEGACY_ROTATION_ORDER[(index + variant as usize) % LEGACY_ROTATION_ORDER.len()]
}

fn cat_markings_svg(coat: CatCoat, spec: CatCoatSpec) -> String {
    match coat {
        CatCoat::Calico => {
            let right = spec.right_ear.unwrap_or(spec.fur);
            let left = spec.left_ear.unwrap_or(spec.fur);
            format!(
                r#"<g opacity="0.92"><path d="M52 33 C72 34 86 45 89 60 C74 62 63 54 57 42 Z" fill="{right}"/><path d="M16 50 C20 38 32 33 44 33 C42 47 30 55 16 56 Z" fill="{left}"/></g>"#
            )
        }
        CatCoat::Ginger => {
            r##"<path d="M44 34 L48 45 M53 33 L54 45 M62 35 L60 45" stroke="#D97B34" stroke-width="3.6"/><ellipse cx="48" cy="82" rx="22" ry="14" fill="#FFF6EA" opacity="0.9"/>"##
                .to_owned()
        }
        CatCoat::Tuxedo => {
            let paw = spec.paw.unwrap_or("#FFFDF9");
            format!(
                r#"<path d="M31 66 C39 58 58 58 65 68 C70 84 62 102 45 104 C28 102 25 82 31 66 Z" fill="{paw}"/>"#
            )
        }
        CatCoat::Siamese => {
            let ear = spec.left_ear.unwrap_or("#594740");
            format!(r#"<ellipse cx="51" cy="68" rx="18" ry="13" fill="{ear}" opacity="0.88"/>"#)
        }
        CatCoat::Blue => {
            r##"<path d="M36 74 C44 69 57 69 64 76 C66 86 58 95 48 95 C38 95 33 84 36 74 Z" fill="#D8DEE9" opacity="0.85"/>"##
                .to_owned()
        }
        CatCoat::Ragdoll => {
            let ear = spec.left_ear.unwrap_or("#7C7480");
            format!(
                r#"<path d="M32 36 Q50 28 70 36 L67 52 Q56 49 50 42 Q44 49 34 52 Z" fill="{ear}"/>"#
            )
        }
        CatCoat::Silver => {
            r##"<path d="M35 37 Q38 43 43 47 M49 34 L50 46 M64 36 Q62 43 57 47" fill="none" stroke="#8A94A3" stroke-width="3"/>"##
                .to_owned()
        }
        CatCoat::Black => String::new(),
    }
}

fn cat_neck_svg(neck: CatNeckAccessory, accent: &str) -> String {
    let body = match neck {
        CatNeckAccessory::None => return String::new(),
        CatNeckAccessory::Bowtie => {
            r##"<g transform="translate(43 82)"><path d="M-12 -5 L0 0 L-12 5 Z M12 -5 L0 0 L12 5 Z" stroke-width="2.2"/><circle r="3.4" fill="#FFFDF9" stroke-width="2"/></g>"##
                .to_owned()
        }
        CatNeckAccessory::Scarf => {
            r#"<path d="M11 77 Q45 87 87 77 L85 90 Q48 101 8 90 Z" stroke-width="2.5"/><path d="M34 85 L36 99 L24 96 L24 82 Z" stroke-width="2.3"/>"#
                .to_owned()
        }
        CatNeckAccessory::Sweater => {
            r##"<path d="M11 78 Q47 88 86 78 L83 102 L6 102 Z" stroke-width="2.6"/><path d="M19 83 L17 98 M29 85 L27 100 M39 86 L38 100 M49 87 V100 M59 86 V100 M69 85 L70 98" stroke="#FFFFFF" stroke-opacity="0.45" stroke-width="2"/>"##
                .to_owned()
        }
        CatNeckAccessory::Moon => format!(
            r##"<path d="M11 77 Q46 86 87 77" fill="none" stroke-width="6.4"/><path d="M11 77 Q46 86 87 77" fill="none" stroke="{accent}" stroke-width="3.6"/><circle cx="42" cy="84" r="5" fill="#F8CA4D" stroke-width="2.2"/><path d="M43.5 81.5 A3 3 0 1 0 43.5 86.5 A2.2 2.2 0 1 1 43.5 81.5Z" fill="#FFF9E0" stroke="none"/>"##
        ),
        CatNeckAccessory::Sailor => {
            r##"<path d="M11 77 L41 82 L87 76 L83 96 L41 101 L7 94 Z" stroke-width="2.4"/><path d="M18 81 L41 85 L77 80" fill="none" stroke="#FFFFFF" stroke-width="2"/>"##
                .to_owned()
        }
        CatNeckAccessory::Cape => {
            r##"<path d="M11 77 Q45 87 87 77 L95 102 L2 102 Z" stroke-width="2.5"/><circle cx="43" cy="84" r="3.2" fill="#F8CA4D" stroke-width="1.8"/>"##
                .to_owned()
        }
    };
    format!(
        r#"<g data-avatar-neck="{id}" fill="{accent}" stroke="{CAT_INK}">{body}</g>"#,
        id = neck.id(),
    )
}

fn cat_head_svg(head: CatHeadAccessory, accent: &str) -> String {
    let body = match head {
        CatHeadAccessory::None => return String::new(),
        CatHeadAccessory::Beret => {
            r#"<g transform="translate(48 27) rotate(-8)" stroke-width="2.6"><ellipse cy="4" rx="22" ry="9"/><path d="M0 -5 L3 -10"/></g>"#
                .to_owned()
        }
        CatHeadAccessory::Glasses => {
            r##"<g stroke-width="2.4"><circle cx="37" cy="62" r="10.6" fill="#FFFFFF" fill-opacity="0.18"/><circle cx="63" cy="62" r="10.6" fill="#FFFFFF" fill-opacity="0.18"/><path d="M47.6 62 H52.4" fill="none"/></g>"##
                .to_owned()
        }
        CatHeadAccessory::Beanie => {
            r##"<g transform="translate(49 26)"><path d="M-19 8 C-18 -8 18 -8 19 8 Z" stroke-width="2.5"/><rect x="-21" y="5" width="42" height="7" rx="3.5" stroke-width="2.4"/><circle cy="-7" r="4.5" fill="#FFFDF9" stroke-width="2.2"/></g>"##
                .to_owned()
        }
        CatHeadAccessory::Vermeer => {
            r##"<circle cx="18.4" cy="46" r="4.4" fill="#FFFDF9" stroke-width="2"/><circle cx="17.2" cy="44.8" r="1.2" fill="#FFFFFF" stroke="none"/>"##
                .to_owned()
        }
        CatHeadAccessory::Straw => format!(
            r##"<g transform="translate(50 26) rotate(-5)" fill="#F2D184" stroke-width="2.4"><ellipse cy="7" rx="28" ry="6.5"/><path d="M-14 6 C-13 -7 13 -7 14 6 Z"/><path d="M-13 4 H13" stroke="{accent}" stroke-width="3.2"/></g>"##
        ),
        CatHeadAccessory::Headphones => {
            r#"<path d="M11 60 C9 20 92 20 88 60" fill="none" stroke-width="4"/><rect x="6" y="53" width="10" height="18" rx="4.5" stroke-width="2.3"/><rect x="83" y="53" width="10" height="18" rx="4.5" stroke-width="2.3"/>"#
                .to_owned()
        }
        CatHeadAccessory::Crown => {
            r##"<g transform="translate(50 26) rotate(-5)"><path d="M-12 7 L-15 -6 L-5 1 L0 -9 L5 1 L15 -6 L12 7 Z" fill="#F9CA4B" stroke-width="2.4"/><circle cy="2" r="2.2" stroke="none"/></g>"##
                .to_owned()
        }
    };
    format!(
        r#"<g data-avatar-head="{id}" fill="{accent}" stroke="{CAT_INK}">{body}</g>"#,
        id = head.id(),
    )
}

/// Deterministic byte-identical SVG cat portrait generator (`BotAvatar.tsx#CatPortrait` 1:1).
/// Preserves `viewBox="0 0 100 100"`, `CAT_INK = #241F1E`, tilted head
/// `translate(-8, 12) rotate(19 42 62)`, and independent frame-edge paw `rotate(19 75 91)`.
pub fn cat_avatar_svg(spec: &BotAvatarSpec, dark: bool, mood: CatMood) -> String {
    let coat = spec.coat.spec();
    let bg = spec.theme.bg(dark);
    let accent = spec.theme.accent();
    let glow_opacity = if dark { "0.08" } else { "0.42" };
    let left_ear = coat.left_ear.unwrap_or(coat.fur);
    let right_ear = coat.right_ear.unwrap_or(coat.fur);
    let paw_fill = coat.paw.unwrap_or(coat.fur);
    let mouth_stroke = coat.mouth.unwrap_or(CAT_INK);
    let whiskers_stroke = coat.whiskers.unwrap_or(CAT_INK);
    let eye_fill = coat.iris.unwrap_or(CAT_INK);

    let cheek_opacity = match mood {
        CatMood::Smile => "0.85",
        _ if spec.coat == CatCoat::Black => "0.45",
        _ => "0.65",
    };

    let markings = cat_markings_svg(spec.coat, coat);
    let neck_svg = cat_neck_svg(spec.neck, accent);
    let head_svg = cat_head_svg(spec.head, accent);

    let eyes_inner = match mood {
        CatMood::Smile => format!(
            r#"<path d="M31 63 Q37 56 43 63 M57 63 Q63 56 69 63" fill="none" stroke="{eye_fill}" stroke-width="3.8"/>"#
        ),
        CatMood::Asleep => format!(
            r#"<path d="M31 63 Q37 68 43 63 M57 63 Q63 68 69 63" fill="none" stroke="{eye_fill}" stroke-width="3.8"/>"#
        ),
        CatMood::Idle | CatMood::Gaze | CatMood::Alert => {
            let r_outer = if mood == CatMood::Alert { "6.8" } else { "6.2" };
            let r_glint = if mood == CatMood::Alert { "2.8" } else { "2.2" };
            let mut eyes = String::from(r#"<g class="bot-avatar-eyes">"#);
            for cx in [37.0_f32, 63.0_f32] {
                eyes.push_str(&format!(
                    r#"<circle cx="{cx}" cy="62" r="{r_outer}" fill="{eye_fill}"/>"#
                ));
                if coat.iris.is_some() {
                    let pupil_x = cx + 0.6;
                    eyes.push_str(&format!(
                        r#"<circle cx="{pupil_x:.1}" cy="62" r="3.1" fill="{CAT_INK}"/>"#
                    ));
                }
                let glint_x = cx + 2.2;
                eyes.push_str(&format!(
                    r##"<circle cx="{glint_x:.1}" cy="59.6" r="{r_glint}" fill="#FFFFFF"/>"##
                ));
            }
            eyes.push_str("</g>");
            eyes
        }
    };

    let expression_transform = if mood == CatMood::Gaze {
        r#" transform="translate(1.4 -1.8)""#
    } else {
        ""
    };

    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="100" height="100">"##,
            r#"<rect width="100" height="100" fill="{bg}"/>"#,
            r##"<circle cx="82" cy="18" r="14" fill="#FFFFFF" opacity="{glow_opacity}"/>"##,
            r#"<g transform="translate(-8, 12) rotate(19 42 62)" stroke-linecap="round" stroke-linejoin="round">"#,
            r#"<path d="M18 48 C13 24 22 12 36 22 L46 36 Z" fill="{left_ear}" stroke="{CAT_INK}" stroke-width="4.2"/>"#,
            r#"<path d="M23 41 C21 28 25 21 33 27 L38 35 Z" fill="{ear_in}"/>"#,
            r#"<path d="M56 34 L67 16 C80 12 87 24 81 46 Z" fill="{right_ear}" stroke="{CAT_INK}" stroke-width="4.2"/>"#,
            r#"<path d="M62 33 L69 22 C76 21 79 28 75 40 Z" fill="{ear_in}"/>"#,
            r#"<path d="M4 102 C2 64 16 32 50 32 C82 32 95 58 88 86 C83 102 68 110 46 110 Z" fill="{fur}" stroke="{CAT_INK}" stroke-width="4.2"/>"#,
            r#"{markings}"#,
            r#"<g fill="{cheek}" opacity="{cheek_opacity}"><ellipse cx="29" cy="72" rx="6.5" ry="4"/><ellipse cx="72" cy="72" rx="6.5" ry="4"/></g>"#,
            r#"<g data-avatar-expression="{expr}"{expression_transform}>{eyes_inner}</g>"#,
            r#"<path d="M47 68 L53 68 L50 72 Z" fill="{nose}"/>"#,
            r#"<path d="M43 75 Q46.5 79 50 74 Q53.5 79 57 75" fill="none" stroke="{mouth_stroke}" stroke-width="2.8"/>"#,
            r#"<path d="M16 66 L26 68 M15 74 L25 74 M75 68 L85 66 M75 74 L86 74" stroke="{whiskers_stroke}" stroke-width="2.4" opacity="0.7"/>"#,
            r#"{neck_svg}"#,
            r#"{head_svg}"#,
            r#"</g>"#,
            r#"<g transform="rotate(19 75 91)" stroke="{CAT_INK}" stroke-linecap="round">"#,
            r#"<ellipse cx="75" cy="91" rx="11" ry="8.5" fill="{paw_fill}" stroke-width="3.8"/>"#,
            r#"<path d="M72 91 L72 95 M78 90 L78 94" stroke-width="2.2"/>"#,
            r#"</g>"#,
            r#"</svg>"#,
        ),
        bg = bg,
        glow_opacity = glow_opacity,
        left_ear = left_ear,
        right_ear = right_ear,
        ear_in = coat.ear_in,
        fur = coat.fur,
        markings = markings,
        cheek = coat.cheek,
        cheek_opacity = cheek_opacity,
        expr = mood.expression_attr(),
        expression_transform = expression_transform,
        eyes_inner = eyes_inner,
        nose = coat.nose,
        mouth_stroke = mouth_stroke,
        whiskers_stroke = whiskers_stroke,
        neck_svg = neck_svg,
        head_svg = head_svg,
        paw_fill = paw_fill,
        CAT_INK = CAT_INK,
    )
}

/// Standalone 48×48 dressing-table accessory artwork (`CatAccessoryArtwork.tsx` 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatAccessoryPart {
    Head(CatHeadAccessory),
    Neck(CatNeckAccessory),
}

pub fn cat_accessory_artwork_svg(part: CatAccessoryPart, accent: &str, dark: bool) -> String {
    let ink = if dark { "#1A1818" } else { CAT_INK };
    let muted = if dark {
        "rgba(255,255,255,0.28)"
    } else {
        "rgba(24,24,28,0.26)"
    };
    let lens_fill = if dark {
        "rgba(255,255,255,0.16)"
    } else {
        "rgba(255,255,255,0.65)"
    };
    let frame_col = if dark { "#E2E4EA" } else { CAT_INK };
    let band_col = if dark { "#D6D8E0" } else { CAT_INK };

    let inner = match part {
        CatAccessoryPart::Head(CatHeadAccessory::None) => format!(
            r#"<path d="M12 27 L10 14 C10 12.5 12 12 13.5 13.5 L20 20 Q24 18.5 28 20 L34.5 13.5 C36 12 38 12.5 38 14 L36 27" fill="none" stroke="{muted}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" stroke-dasharray="3 3"/><path d="M15 33 Q24 37 33 33" fill="none" stroke="{muted}" stroke-width="2" stroke-linecap="round" stroke-dasharray="3 3"/>"#
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Beret) => format!(
            r#"<g transform="translate(24 26) rotate(-10)"><ellipse cx="0" cy="2" rx="16.5" ry="7.8" fill="{accent}" stroke="{ink}" stroke-width="2.2"/><path d="M-9 -1 C-4 -4, 4 -4, 9 -1" fill="none" stroke="rgba(255,255,255,0.45)" stroke-width="1.8" stroke-linecap="round"/><path d="M0 -6 L2.5 -11" stroke="{ink}" stroke-width="2.3" stroke-linecap="round"/><path d="M-12 7.5 Q0 10.5 12 7.5" fill="none" stroke="{ink}" stroke-width="2" stroke-linecap="round"/></g>"#
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Glasses) => format!(
            r#"<g stroke="{frame_col}" stroke-width="2.3" stroke-linecap="round"><circle cx="15.5" cy="25" r="7.5" fill="{lens_fill}"/><circle cx="32.5" cy="25" r="7.5" fill="{lens_fill}"/><path d="M23 24.5 Q24 22.8 25 24.5" fill="none"/><path d="M6.5 23 L8 24.5 M41.5 23 L40 24.5" fill="none"/><path d="M12.5 22.5 L15 20.5 M29.5 22.5 L32 20.5" stroke="{accent}" stroke-width="1.8" opacity="0.85"/></g>"#
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Beanie) => format!(
            r##"<g transform="translate(24 27)"><circle cx="0" cy="-14" r="4.3" fill="#FFFDF9" stroke="{ink}" stroke-width="2"/><path d="M-14 3 C-13.5 -11, 13.5 -11, 14 3 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2"/><path d="M-5 -8 L-5 2 M0 -9.5 L0 2 M5 -8 L5 2" stroke="rgba(255,255,255,0.35)" stroke-width="1.6" stroke-linecap="round"/><rect x="-16" y="1.5" width="32" height="7" rx="3.5" fill="{accent}" stroke="{ink}" stroke-width="2.2"/><path d="M-9 2.5 V7.5 M-3 2.5 V7.5 M3 2.5 V7.5 M9 2.5 V7.5" stroke="rgba(255,255,255,0.4)" stroke-width="1.5" stroke-linecap="round"/></g>"##
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Vermeer) => format!(
            r##"<path d="M24 10 C27 10, 28.5 13, 26.5 15.5 L24 18" fill="none" stroke="#E5B23E" stroke-width="2.3" stroke-linecap="round"/><circle cx="24" cy="18.5" r="2.2" fill="#F8CA4D" stroke="{ink}" stroke-width="1.6"/><circle cx="24" cy="29.5" r="9" fill="#FFFDF8" stroke="{ink}" stroke-width="2.2"/><path d="M18 33 A7.5 7.5 0 0 0 30.5 32.5" fill="none" stroke="{accent}" stroke-width="2.4" stroke-linecap="round" opacity="0.32"/><circle cx="20.8" cy="26.2" r="2.4" fill="#FFFFFF"/><circle cx="28" cy="24" r="1.1" fill="#FFFFFF" opacity="0.8"/>"##
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Straw) => format!(
            r##"<g transform="translate(24 26) rotate(-6)"><ellipse cx="0" cy="4.5" rx="19" ry="5.5" fill="#F2D184" stroke="{ink}" stroke-width="2.2"/><path d="M-10.5 3.5 C-10 -9.5, 10 -9.5, 10.5 3.5 Z" fill="#F5D994" stroke="{ink}" stroke-width="2.2"/><path d="M-10.4 1.5 Q0 3.8 10.4 1.5" fill="none" stroke="{accent}" stroke-width="3.6" stroke-linecap="round"/><path d="M8.5 2 L14 6.5" stroke="{accent}" stroke-width="2.4" stroke-linecap="round"/></g>"##
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Headphones) => format!(
            r#"<path d="M11 26 C11 11, 37 11, 37 26" fill="none" stroke="{band_col}" stroke-width="3.2" stroke-linecap="round"/><rect x="7" y="21.5" width="7.5" height="14" rx="3.75" fill="{accent}" stroke="{ink}" stroke-width="2"/><rect x="33.5" y="21.5" width="7.5" height="14" rx="3.75" fill="{accent}" stroke="{ink}" stroke-width="2"/><path d="M9.8 25 V32 M38.2 25 V32" stroke="rgba(255,255,255,0.45)" stroke-width="1.5" stroke-linecap="round"/>"#
        ),
        CatAccessoryPart::Head(CatHeadAccessory::Crown) => format!(
            r##"<g transform="translate(24 27) rotate(-5)"><path d="M-13 8 L-15.5 -6 L-6 1.5 L0 -10.5 L6 1.5 L15.5 -6 L13 8 Z" fill="#F9CA4B" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M-11 4.5 H11" stroke="rgba(255,255,255,0.5)" stroke-width="1.5" stroke-linecap="round"/><circle cx="0" cy="1.2" r="2.8" fill="{accent}" stroke="{ink}" stroke-width="1.4"/><circle cx="-7.5" cy="2.6" r="1.4" fill="#FFFDF9"/><circle cx="7.5" cy="2.6" r="1.4" fill="#FFFDF9"/></g>"##
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::None) => format!(
            r#"<path d="M10 21 Q24 31 38 21" fill="none" stroke="{muted}" stroke-width="2.4" stroke-linecap="round" stroke-dasharray="3.2 3.2"/><circle cx="24" cy="29" r="3" fill="none" stroke="{muted}" stroke-width="1.8" stroke-dasharray="2 2"/>"#
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::Bowtie) => format!(
            r##"<g transform="translate(24 24)"><path d="M-16 -8.5 L-1 0 L-16 8.5 Q-18 0 -16 -8.5 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M16 -8.5 L1 0 L16 8.5 Q18 0 16 -8.5 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M-11 -2 L-6 0 M11 -2 L6 0" stroke="rgba(255,255,255,0.45)" stroke-width="1.6" stroke-linecap="round"/><circle cx="0" cy="0" r="4.4" fill="#FFFDF9" stroke="{ink}" stroke-width="2.1"/></g>"##
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::Scarf) => format!(
            r#"<path d="M27 24 L32 39 L22 39 L20 26 Z" fill="{accent}" stroke="{ink}" stroke-width="2.1" stroke-linejoin="round"/><path d="M9 15 Q24 23 39 15 L38 26 Q24 32 10 26 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M14 21 Q24 26 34 21" fill="none" stroke="rgba(255,255,255,0.42)" stroke-width="1.7" stroke-linecap="round"/><path d="M24 35 V39 M28 35 V39" stroke="rgba(255,255,255,0.45)" stroke-width="1.4" stroke-linecap="round"/>"#
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::Sweater) => format!(
            r#"<path d="M9 17 Q24 23 39 17 L41 34 Q24 38 7 34 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M15 21 V33 M21 22.5 V34 M27 22.5 V34 M33 21 V33" stroke="rgba(255,255,255,0.48)" stroke-width="2" stroke-linecap="round"/>"#
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::Moon) => format!(
            r##"<path d="M9 17 Q24 26 39 17" fill="none" stroke="{accent}" stroke-width="5" stroke-linecap="round"/><path d="M9 17 Q24 26 39 17" fill="none" stroke="{ink}" stroke-width="1.3" stroke-linecap="round" opacity="0.35"/><circle cx="24" cy="29.5" r="7.5" fill="#F8CA4D" stroke="{ink}" stroke-width="2.2"/><path d="M26 25.5 A4.4 4.4 0 1 0 26 33.5 A3.2 3.2 0 1 1 26 25.5 Z" fill="#FFF9E0"/>"##
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::Sailor) => format!(
            r##"<path d="M9 14 L24 25 L39 14 L36 33 L24 37 L12 33 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M14 18.5 L24 26.5 L34 18.5" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/><circle cx="24" cy="29" r="2.2" fill="#FFFDF9" stroke="{ink}" stroke-width="1.4"/>"##
        ),
        CatAccessoryPart::Neck(CatNeckAccessory::Cape) => format!(
            r##"<path d="M12 16 Q24 21 36 16 L41 36 Q24 39.5 7 36 Z" fill="{accent}" stroke="{ink}" stroke-width="2.2" stroke-linejoin="round"/><path d="M16 23 L13 34 M32 23 L35 34" stroke="rgba(255,255,255,0.34)" stroke-width="1.6" stroke-linecap="round"/><circle cx="24" cy="19.5" r="3.6" fill="#F8CA4D" stroke="{ink}" stroke-width="1.9"/>"##
        ),
    };

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="44" height="44">{inner}</svg>"#
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CatCacheKey {
    spec: BotAvatarSpec,
    dark: bool,
    mood: CatMood,
}

fn cached_cat_svg(spec: BotAvatarSpec, dark: bool, mood: CatMood) -> ImageSrc {
    static CACHE: OnceLock<RwLock<VecDeque<(CatCacheKey, ImageSrc)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(VecDeque::new()));
    let key = CatCacheKey { spec, dark, mood };
    if let Ok(mut guard) = cache.write()
        && let Some(i) = guard.iter().position(|(k, _)| k == &key)
        && let Some(item) = guard.remove(i)
    {
        let src = item.1.clone();
        guard.push_front(item);
        return src;
    }
    let markup = cat_avatar_svg(&spec, dark, mood);
    let src = ImageSrc::svg_markup(&markup);
    if let Ok(mut guard) = cache.write() {
        guard.push_front((key, src.clone()));
        guard.truncate(256);
    }
    src
}

/// Top-right execution engine badge decision (`botChannelBadge.ts` 1:1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChannelBadge {
    pub executor_kind: String,
    pub manifest_id: String,
}

/// LLM model-provider names that MUST NEVER wear a top-right execution engine badge.
const FORBIDDEN_LLM_PROVIDERS: &[&str] = &[
    "deepseek",
    "minimax",
    "zhipu",
    "glm",
    "openai",
    "anthropic",
    "google",
    "moonshot",
    "kimi",
    "qwen",
    "openrouter",
    "siliconflow",
    "ollama",
    "bedrock",
    "vertex",
    "volcengine",
    "doubao",
    "baichuan",
    "xai",
];

/// Resolves the top-right corner execution engine badge for a Bot avatar:
/// - External execution engines (`codex`, `claude-code`, `opencode`, `gemini-cli`,
///   and catalog ACP runtimes) return `Some(BotChannelBadge)` with their official mark.
/// - `Peer Core` (`peer`, `""`, `None`) returns `None` (strict blank sky — NEVER cat-on-cat).
/// - Bare LLM model providers (`deepseek`, `minimax`, `zhipu`, `openai`, `anthropic`, etc.)
///   return `None` (model-provider logos NEVER stand in for an execution engine).
pub fn resolve_bot_channel_badge(
    executor_kind: Option<&str>,
    runtime_manifest_id: Option<&str>,
) -> Option<BotChannelBadge> {
    let raw_kind = executor_kind.unwrap_or("").trim();
    let raw_manifest = runtime_manifest_id.unwrap_or("").trim();

    let kind_norm = raw_kind.to_ascii_lowercase();
    let manifest_norm = raw_manifest.to_ascii_lowercase();

    // Pure Peer Core or empty -> strict blank corner.
    let kind_is_peer = kind_norm.is_empty() || kind_norm == "peer";
    let manifest_is_peer = manifest_norm.is_empty() || manifest_norm == "peer";
    if kind_is_peer && manifest_is_peer {
        return None;
    }

    // Bare LLM model-provider names must never masquerade as an execution engine.
    let is_bare_llm_provider =
        |candidate: &str| !candidate.is_empty() && FORBIDDEN_LLM_PROVIDERS.contains(&candidate);

    // First try official external engine catalog resolution on manifest, then kind.
    if let Some(brand_id) = resolve_runtime_brand_id(if manifest_is_peer {
        None
    } else {
        Some(raw_manifest)
    })
    .filter(|_| !is_bare_llm_provider(&manifest_norm))
    {
        return Some(BotChannelBadge {
            executor_kind: if kind_is_peer {
                brand_id.to_owned()
            } else {
                raw_kind.to_owned()
            },
            manifest_id: brand_id.to_owned(),
        });
    }

    if let Some(brand_id) =
        resolve_runtime_brand_id(if kind_is_peer { None } else { Some(raw_kind) })
            .filter(|_| !is_bare_llm_provider(&kind_norm))
    {
        return Some(BotChannelBadge {
            executor_kind: raw_kind.to_owned(),
            manifest_id: brand_id.to_owned(),
        });
    }

    // Explicit custom ACP engine (not a bare LLM provider) wears the neutral ACP cube.
    if (kind_norm == "acp" || manifest_norm == "custom_acp")
        && !is_bare_llm_provider(&manifest_norm)
    {
        return Some(BotChannelBadge {
            executor_kind: "acp".to_owned(),
            manifest_id: if manifest_is_peer {
                "custom_acp".to_owned()
            } else {
                raw_manifest.to_owned()
            },
        });
    }

    None
}

/// Optional bottom-right corner decoration for an avatar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarCornerMarker {
    None,
    /// Solid semantic status dot with 2px surface ring (`BotRow` / non-global pinned tile).
    StatusDot(StatusTone),
    /// Global `Peer` pinned tile golden star badge (`ws-star`).
    GlobalStar,
}

/// Renders a Bot avatar (custom uploaded photo if available, otherwise the
/// byte-identical cached original SVG cat) with optional top-right external
/// execution engine badge and bottom-right status dot / global star badge.
#[allow(clippy::too_many_arguments)]
pub fn bot_avatar_view(
    spec: BotAvatarSpec,
    custom_image_data_url: Option<&str>,
    size_pt: f32,
    radius_pt: f32,
    dark: bool,
    mood: CatMood,
    executor_kind: Option<&str>,
    runtime_manifest_id: Option<&str>,
    corner_marker: AvatarCornerMarker,
    surface_ring_color: Hsla,
    palette: FrostPalette,
) -> View {
    let inner_border = palette.hairline;

    let media_frame = if let Some(data_url) = custom_image_data_url
        .map(str::trim)
        .filter(|url| url.starts_with("data:image/"))
    {
        view()
            .w(px(size_pt))
            .h(px(size_pt))
            .rounded(px(radius_pt))
            .overflow_hidden()
            .border_1()
            .border_color(inner_border)
            .child(
                image(ImageSrc::from(data_url.to_owned()))
                    .w(px(size_pt))
                    .h(px(size_pt)),
            )
    } else {
        let src = cached_cat_svg(spec, dark, mood);
        view()
            .w(px(size_pt))
            .h(px(size_pt))
            .rounded(px(radius_pt))
            .overflow_hidden()
            .border_1()
            .border_color(inner_border)
            .child(svg(src).w(px(size_pt)).h(px(size_pt)))
    };

    let mut host = view()
        .relative()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .child(media_frame);

    // Top-right external execution engine badge disc (strictly omitted for Peer Core).
    if let Some(badge) = resolve_bot_channel_badge(executor_kind, runtime_manifest_id) {
        let disc_size = (size_pt * 0.42).clamp(15.0, 22.0);
        let mark_size = (disc_size * 0.66).clamp(10.0, 14.0);
        let offset = -(disc_size * 0.16);
        let badge_disc = view()
            .absolute()
            .top(px(offset))
            .right(px(offset))
            .z_index(3)
            .w(px(disc_size))
            .h(px(disc_size))
            .rounded(px(RADIUS_PILL))
            .bg(surface_ring_color)
            .p(px(1.5))
            .items_center()
            .justify_center()
            .child(
                view()
                    .w_full()
                    .h_full()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.runtime_badge_fill)
                    .items_center()
                    .justify_center()
                    .child(executor_brand_icon(
                        &badge.executor_kind,
                        Some(&badge.manifest_id),
                        mark_size,
                        dark,
                    )),
            );
        host = host.child(badge_disc);
    }

    // Bottom-right corner status dot or Global Peer golden star.
    match corner_marker {
        AvatarCornerMarker::None => {}
        AvatarCornerMarker::StatusDot(tone) => {
            let dot_size = if size_pt >= 48.0 { 9.0 } else { 8.0 };
            let outer = dot_size + 4.0;
            let dot_host = view()
                .absolute()
                .bottom(px(-2.0))
                .right(px(-2.0))
                .z_index(3)
                .w(px(outer))
                .h(px(outer))
                .rounded(px(RADIUS_PILL))
                .bg(surface_ring_color)
                .items_center()
                .justify_center()
                .child(super::controls::status_dot(tone, dot_size, None, palette));
            host = host.child(dot_host);
        }
        AvatarCornerMarker::GlobalStar => {
            let star_outer = 19.0;
            let star_host = view()
                .absolute()
                .bottom(px(-3.0))
                .right(px(-3.0))
                .z_index(3)
                .w(px(star_outer))
                .h(px(star_outer))
                .rounded(px(RADIUS_PILL))
                .bg(surface_ring_color)
                .items_center()
                .justify_center()
                .child(
                    view()
                        .w(px(15.0))
                        .h(px(15.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.star_badge_bg)
                        .items_center()
                        .justify_center()
                        .child(peer_icon(PeerIconName::Star, 10.0, palette.star_badge_fg)),
                );
            host = host.child(star_host);
        }
    }

    host
}

pub fn welcome_cat(spec: BotAvatarSpec, dark: bool, size: f32) -> View {
    view().items_center().justify_center().child(
        svg(cached_cat_svg(spec, dark, CatMood::Smile))
            .w(px(size))
            .h(px(size)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cat_avatar_svg_preserves_original_geometry_ink_and_all_coats_moods_accessories() {
        assert_eq!(CatCoat::ALL.len(), 8);
        assert_eq!(CatBgTheme::ALL.len(), 8);
        assert_eq!(CatMood::ALL.len(), 5);
        assert_eq!(CatHeadAccessory::ALL.len(), 8);
        assert_eq!(CatNeckAccessory::ALL.len(), 7);

        // Verify all 8 coats × 5 moods across Paper & Obsidian.
        for &coat in CatCoat::ALL {
            for &mood in CatMood::ALL {
                let spec = BotAvatarSpec {
                    coat,
                    theme: CatBgTheme::Indigo,
                    head: CatHeadAccessory::None,
                    neck: CatNeckAccessory::Moon,
                };
                for dark in [false, true] {
                    let svg_a = cat_avatar_svg(&spec, dark, mood);
                    let svg_b = cat_avatar_svg(&spec, dark, mood);
                    assert_eq!(svg_a, svg_b, "cat_avatar_svg must be deterministic");
                    assert!(svg_a.contains(r#"viewBox="0 0 100 100""#));
                    assert!(svg_a.contains(CAT_INK));
                    assert!(svg_a.contains(r#"transform="translate(-8, 12) rotate(19 42 62)""#));
                    assert!(svg_a.contains(r#"transform="rotate(19 75 91)""#));
                    assert!(svg_a.contains(r#"cx="75" cy="91" rx="11" ry="8.5""#));
                    assert!(svg_a.contains(coat.spec().fur));
                }
            }
        }

        // Verify all 8 head & 7 neck accessories render cleanly in portrait and 48×48 artwork.
        for &head in CatHeadAccessory::ALL {
            let spec = BotAvatarSpec {
                coat: CatCoat::Calico,
                theme: CatBgTheme::Coral,
                head,
                neck: CatNeckAccessory::None,
            };
            let portrait = cat_avatar_svg(&spec, false, CatMood::Idle);
            if head != CatHeadAccessory::None {
                assert!(portrait.contains(&format!(r#"data-avatar-head="{}""#, head.id())));
            }
            let art = cat_accessory_artwork_svg(
                CatAccessoryPart::Head(head),
                CatBgTheme::Coral.accent(),
                false,
            );
            assert!(art.contains(r#"viewBox="0 0 48 48""#));
        }

        for &neck in CatNeckAccessory::ALL {
            let spec = BotAvatarSpec {
                coat: CatCoat::Silver,
                theme: CatBgTheme::Indigo,
                head: CatHeadAccessory::None,
                neck,
            };
            let portrait = cat_avatar_svg(&spec, true, CatMood::Smile);
            if neck != CatNeckAccessory::None {
                assert!(portrait.contains(&format!(r#"data-avatar-neck="{}""#, neck.id())));
            }
            let art = cat_accessory_artwork_svg(
                CatAccessoryPart::Neck(neck),
                CatBgTheme::Indigo.accent(),
                true,
            );
            assert!(art.contains(r#"viewBox="0 0 48 48""#));
        }
    }

    #[test]
    fn global_peer_cat_matches_silver_indigo_moon_collar() {
        let peer = BotAvatarSpec::global_peer();
        assert_eq!(peer.coat, CatCoat::Silver);
        assert_eq!(peer.theme, CatBgTheme::Indigo);
        assert_eq!(peer.head, CatHeadAccessory::None);
        assert_eq!(peer.neck, CatNeckAccessory::Moon);

        let light = cat_avatar_svg(&peer, false, CatMood::Idle);
        let dark = cat_avatar_svg(&peer, true, CatMood::Idle);
        assert!(light.contains("#DFE8FF"));
        assert!(dark.contains("#243150"));
        assert!(light.contains("#F8CA4D"));
        assert!(light.contains("#DCE2E8"));
    }

    #[test]
    fn distinct_project_avatar_rotation() {
        let mut bots = vec![crate::rpc::BotListItem {
            workspace_id: "ws-global".into(),
            profile: crate::rpc::BotProfileSummary {
                display_name: "Peer".into(),
                kind: crate::rpc::BotKind::Global,
                avatar: Some(BotAvatarSpec::global_peer().to_model()),
                ..Default::default()
            },
            ..Default::default()
        }];
        let assigned = assign_distinct_project_avatars(&bots, 7);
        assert_eq!(assigned.len(), 7);
        let coats: std::collections::HashSet<_> = assigned.iter().map(|s| s.coat).collect();
        let themes: std::collections::HashSet<_> = assigned.iter().map(|s| s.theme).collect();
        assert_eq!(coats.len(), 7);
        assert_eq!(themes.len(), 7);
        assert!(!coats.contains(&CatCoat::Silver));
        assert!(!themes.contains(&CatBgTheme::Indigo));

        // Adding one existing Calico/Aqua project Bot shifts the next pick away from Calico/Aqua.
        bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-p1".into(),
            profile: crate::rpc::BotProfileSummary {
                display_name: "Alpha".into(),
                kind: crate::rpc::BotKind::Project,
                avatar: Some(assigned[0].to_model()),
                ..Default::default()
            },
            ..Default::default()
        });
        let next = assign_distinct_project_avatars(&bots, 1);
        assert_ne!(next[0].coat, CatCoat::Calico);
        assert_ne!(next[0].theme, CatBgTheme::Aqua);
    }

    #[test]
    fn channel_badge_strictly_leaves_peer_core_and_llm_providers_blank() {
        // Peer Core & empty inputs -> strict None (zero cat-on-cat).
        assert_eq!(resolve_bot_channel_badge(None, None), None);
        assert_eq!(resolve_bot_channel_badge(Some(""), None), None);
        assert_eq!(resolve_bot_channel_badge(Some("peer"), None), None);
        assert_eq!(resolve_bot_channel_badge(Some("peer"), Some("peer")), None);
        assert_eq!(resolve_bot_channel_badge(Some("PEER"), Some("")), None);

        // Bare LLM model providers -> strict None (never masquerade as execution engine).
        for provider in [
            "deepseek",
            "minimax",
            "zhipu",
            "glm",
            "openai",
            "anthropic",
            "google",
            "openrouter",
            "ollama",
        ] {
            assert_eq!(
                resolve_bot_channel_badge(Some(provider), None),
                None,
                "LLM provider '{provider}' must never render a cat corner badge"
            );
            assert_eq!(
                resolve_bot_channel_badge(Some("peer"), Some(provider)),
                None,
                "LLM provider manifest '{provider}' must never render a cat corner badge"
            );
        }

        // Real external execution engines -> official brand badge.
        assert_eq!(
            resolve_bot_channel_badge(Some("codex"), None)
                .map(|b| b.manifest_id)
                .as_deref(),
            Some("codex-acp")
        );
        assert_eq!(
            resolve_bot_channel_badge(Some("claude_code"), None)
                .map(|b| b.manifest_id)
                .as_deref(),
            Some("claude-acp")
        );
        assert_eq!(
            resolve_bot_channel_badge(Some("claude-code"), None)
                .map(|b| b.manifest_id)
                .as_deref(),
            Some("claude-acp")
        );
        assert_eq!(
            resolve_bot_channel_badge(Some("acp"), Some("opencode"))
                .map(|b| b.manifest_id)
                .as_deref(),
            Some("opencode")
        );
        assert_eq!(
            resolve_bot_channel_badge(Some("acp"), Some("gemini-cli"))
                .map(|b| b.manifest_id)
                .as_deref(),
            Some("gemini")
        );
    }
}
