//! Sidebar chrome utility bar (top) and `BotSidebarTools` footer (bottom),
//! aligned 1:1 with `BotSidebarTools.tsx`, `botSidebarToolbarAlignment.test.ts`,
//! and `botVersionPlacement.test.ts`.

#![forbid(unsafe_code)]

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::ui::{
    controls::chrome_icon_button,
    i18n::UiStrings,
    icons::{PeerIconName, peer_icon},
    theme::{
        FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, SIDEBAR_GUTTER, TITLE_BAR_HEIGHT,
        TRAFFIC_LIGHTS_CLEARANCE,
    },
};

/// Callbacks for the top sidebar utility strip.
pub struct SidebarTopActions {
    pub on_toggle_sidebar: Box<dyn Fn() + 'static>,
    pub on_toggle_search: Box<dyn Fn() + 'static>,
    pub on_nav_back: Box<dyn Fn() + 'static>,
    pub on_nav_forward: Box<dyn Fn() + 'static>,
    pub on_new_bot: Box<dyn Fn() + 'static>,
}

/// Top sidebar utility bar (`48pt` height, `84pt` left traffic-light clearance,
/// window-draggable, 5 uniform `28×28pt` SVG buttons with `2pt` gap).
pub fn sidebar_top_utilbar(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    search_open: Signal<bool>,
    actions: SidebarTopActions,
) -> View {
    let on_toggle_sidebar = actions.on_toggle_sidebar;
    let on_toggle_search = actions.on_toggle_search;
    let on_nav_back = actions.on_nav_back;
    let on_nav_forward = actions.on_nav_forward;
    let on_new_bot = actions.on_new_bot;

    view()
        .h(px(TITLE_BAR_HEIGHT))
        .pl(px(TRAFFIC_LIGHTS_CLEARANCE))
        .pr(px(SIDEBAR_GUTTER))
        .flex_row()
        .items_center()
        .justify_between()
        .window_drag(true)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(chrome_icon_button(
                    theme,
                    PeerIconName::PanelLeft,
                    strings.collapse_sidebar,
                    || false,
                    on_toggle_sidebar,
                ))
                .child(chrome_icon_button(
                    theme,
                    PeerIconName::Search,
                    strings.search_bots,
                    move || search_open.get(),
                    on_toggle_search,
                ))
                .child(chrome_icon_button(
                    theme,
                    PeerIconName::ChevronLeft,
                    strings.nav_back,
                    || false,
                    on_nav_back,
                ))
                .child(chrome_icon_button(
                    theme,
                    PeerIconName::ChevronRight,
                    strings.nav_forward,
                    || false,
                    on_nav_forward,
                )),
        )
        .child(chrome_icon_button(
            theme,
            PeerIconName::Plus,
            strings.new_bot,
            || false,
            on_new_bot,
        ))
}

/// Callbacks for the bottom `BotSidebarTools` footer row.
pub struct SidebarFooterActions {
    pub on_settings: Box<dyn Fn() + 'static>,
    pub on_usage: Box<dyn Fn() + 'static>,
    pub on_remote: Box<dyn Fn() + 'static>,
}

/// Bottom sidebar footer (`BotSidebarTools.tsx` 1:1):
/// `设置` (icon + label), `用量` (trend icon), `远程` (phone icon), spacer,
/// and right-aligned single-line version `v0.1.0-rc.55`. Zero border / zero divider.
pub fn sidebar_footer_tools(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    actions: SidebarFooterActions,
) -> View {
    let on_settings = actions.on_settings;
    let on_usage = actions.on_usage;
    let on_remote = actions.on_remote;
    let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));
    let hover_bg = move || theme.get().palette().chrome_hover;
    let ring = move || theme.get().palette().focus_ring;

    view()
        .h(px(44.0))
        .px(px(SIDEBAR_GUTTER))
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .flex_shrink_0()
        .child(
            view()
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(RADIUS_CHIP))
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg()))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(ring())
                })
                .on_press(on_settings)
                .label(strings.settings)
                .child(dynamic(move || {
                    peer_icon(
                        PeerIconName::Settings,
                        14.0,
                        theme.get().palette().graphite_soft,
                    )
                }))
                .child(
                    text(strings.settings)
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme.get().palette().graphite_soft),
                ),
        )
        .child(chrome_icon_button(
            theme,
            PeerIconName::UsageChart,
            strings.usage,
            || false,
            on_usage,
        ))
        .child(chrome_icon_button(
            theme,
            PeerIconName::Smartphone,
            strings.remote,
            || false,
            on_remote,
        ))
        .child(view().flex_1())
        .child(
            text(version_text)
                .text_size(px(FONT_SIZE_MICRO))
                .whitespace_nowrap()
                .text_color(move || theme.get().palette().graphite_mute),
        )
}
