//! Sidebar chrome utility bar (top) and `BotSidebarTools` footer (bottom),
//! aligned 1:1 with `BotSidebarTools.tsx`, `botSidebarToolbarAlignment.test.ts`,
//! `botVersionPlacement.test.ts`, and ADR 39 / ADR 166 sidebar update download ring.

#![forbid(unsafe_code)]

use nsh_core::{
    element::{ImageSrc, View, svg},
    geometry::px,
    prelude::*,
};

use crate::{
    ui::{
        controls::chrome_icon_button,
        i18n::UiStrings,
        icons::PeerIconName,
        theme::{
            CURVE_PILL, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_PILL, SIDEBAR_GUTTER,
            StatusTone, TITLE_BAR_HEIGHT, TRAFFIC_LIGHTS_CLEARANCE,
        },
    },
    updater::{UpdaterPhase, UpdaterSnapshot},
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
    can_navigate: bool,
    actions: SidebarTopActions,
) -> View {
    let on_toggle_sidebar = actions.on_toggle_sidebar;
    let on_toggle_search = actions.on_toggle_search;
    let on_nav_back = actions.on_nav_back;
    let on_nav_forward = actions.on_nav_forward;
    let on_new_bot = actions.on_new_bot;

    view()
        .h(px(TITLE_BAR_HEIGHT))
        .test_id("left-header")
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
                .child(if can_navigate {
                    view()
                        .flex_row()
                        .gap(px(2.))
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
                        ))
                } else {
                    view()
                }),
        )
        .child(chrome_icon_button(
            theme,
            PeerIconName::Plus,
            strings.new_bot,
            || false,
            on_new_bot,
        ))
}

/// Builds a crisp Frost v2 vector SVG circular progress ring (zero timers, zero bare hex).
pub fn updater_progress_ring_svg(percent: f32, theme: FrostTheme, phase: UpdaterPhase) -> String {
    let tone = match phase {
        UpdaterPhase::ReadyToRestart => StatusTone::Success,
        UpdaterPhase::Stalled => StatusTone::Warning,
        UpdaterPhase::Error => StatusTone::Error,
        _ => StatusTone::Idle,
    };
    let (track, stroke) = theme.updater_ring_svg_colors(tone);
    let clamped = percent.clamp(0.0, 100.0);
    // Circle r=7 => circumference = 2 * pi * 7 = 43.982
    let circumference = 43.982_f32;
    let filled = (circumference * (clamped / 100.0)).max(if clamped > 0.0 { 2.5 } else { 0.0 });
    let gap = (circumference - filled).max(0.0);

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18" fill="none"><circle cx="9" cy="9" r="7" stroke="{track}" stroke-width="2"/><circle cx="9" cy="9" r="7" stroke="{stroke}" stroke-width="2" stroke-linecap="round" stroke-dasharray="{filled:.2} {gap:.2}" transform="rotate(-90 9 9)"/></svg>"#
    )
}

/// Callbacks for the bottom `BotSidebarTools` footer row.
pub struct SidebarFooterActions {
    pub on_settings: Box<dyn Fn() + 'static>,
    pub on_usage: Box<dyn Fn() + 'static>,
    pub on_remote: Box<dyn Fn() + 'static>,
    pub on_open_updates: Box<dyn Fn() + 'static>,
}

/// Settings and usage precede a flexible spacer and the version or update progress.
/// In RC1, mobile device management stays in Settings without a footer shortcut.
pub fn sidebar_footer_tools(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    updater: &UpdaterSnapshot,
    zh: bool,
    actions: SidebarFooterActions,
) -> View {
    let on_settings = actions.on_settings;
    let on_usage = actions.on_usage;
    let on_open_updates = actions.on_open_updates;
    let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));
    let hover_bg = move || theme.get().palette().chrome_hover;
    let ring = move || theme.get().palette().focus_ring;

    let show_ring = updater.ring_visible();
    let ring_percent = updater.percent();
    let ring_phase = updater.phase;
    let ring_label = updater.ring_compact_label(zh);
    let ring_tooltip = updater.progress_tooltip(zh);

    let trailing = if show_ring {
        let label_for_a11y = ring_tooltip.clone();
        let _ = (hover_bg, ring);
        crate::ui::controls::peer_pressable(theme, label_for_a11y, on_open_updates)
            .h(px(26.0))
            .px(px(7.0))
            .rounded(px(RADIUS_PILL))
            .border_curve(CURVE_PILL)
            .bg(move || theme.get().palette().badge_neutral_bg)
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .hover(move |s| s.bg(theme.get().palette().chrome_hover))
            .tooltip(
                view()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(RADIUS_CHIP))
                    .bg(move || theme.get().palette().paper_raised)
                    .child(
                        text(ring_tooltip)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(move || theme.get().palette().graphite_base),
                    ),
            )
            .child(dynamic(move || {
                let markup = updater_progress_ring_svg(ring_percent, theme.get(), ring_phase);
                svg(ImageSrc::svg_markup(&markup)).w(px(15.0)).h(px(15.0))
            }))
            .child(
                text(ring_label)
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || theme.get().palette().graphite_base),
            )
    } else {
        view().child(
            text(version_text)
                .text_size(px(FONT_SIZE_MICRO))
                .whitespace_nowrap()
                .text_color(move || theme.get().palette().graphite_mute),
        )
    };

    view()
        .h(px(44.0))
        .px(px(SIDEBAR_GUTTER))
        .flex_row()
        .items_center()
        .gap(px(1.0))
        .flex_shrink_0()
        .child(
            crate::ui::controls::PeerButton::ghost(theme, strings.settings)
                .height(28.0)
                .padding_x(8.0)
                .icon_leading(PeerIconName::Settings, 14.0)
                .on_press(on_settings)
                .build()
                .test_id("sidebar-footer-settings"),
        )
        .child(
            chrome_icon_button(
                theme,
                PeerIconName::UsageChart,
                strings.usage,
                || false,
                on_usage,
            )
            .test_id("sidebar-footer-usage"),
        )
        .child(view().flex_1())
        .child(trailing)
}

#[cfg(test)]
mod r45_alignment_tests {
    use super::*;

    #[test]
    fn bottom_toolbar_controls_share_vertical_centerline() {
        #[component]
        fn Harness() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
            let updater = UpdaterSnapshot::default();
            let actions = SidebarFooterActions {
                on_settings: Box::new(|| {}),
                on_usage: Box::new(|| {}),
                on_remote: Box::new(|| {}),
                on_open_updates: Box::new(|| {}),
            };
            view()
                .w(px(260.0))
                .h(px(64.0))
                .flex_col()
                .child(sidebar_footer_tools(
                    theme, strings, &updater, true, actions,
                ))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut cfg = nsh_engine::EngineConfig::new(root);
        cfg.viewport = nsh_core::geometry::size(px(260.0), px(64.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        app.first_render().unwrap();
        let screen = app.screen();
        let nodes = screen.layout_nodes();
        let control = |tid: &str| {
            let node = nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(tid))
                .unwrap_or_else(|| panic!("missing toolbar control: {tid}"));
            assert!(!node.hidden);
            assert_eq!(screen.press_target(&format!("id:{tid}")), Ok(Some(node.id)));
            node
        };
        let settings = control("sidebar-footer-settings");
        let usage = control("sidebar-footer-usage");
        let settings_y = settings.bounds.center().y.0;
        let usage_y = usage.bounds.center().y.0;
        assert!(
            (settings_y - usage_y).abs() <= 1.0,
            "settings center ({settings_y}) vs usage ({usage_y}) must differ by <= 1pt"
        );
        assert_eq!(usage.bounds.origin.x.0 - settings.bounds.right().0, 1.0);
        assert_eq!(settings.parent, usage.parent);
        assert_eq!(
            nodes.iter().filter(|n| n.parent == settings.parent).count(),
            4,
            "idle footer must contain only settings, usage, spacer and version"
        );
        assert_eq!(screen.count("role:button"), Ok(2));
        assert!(
            nodes
                .iter()
                .all(|n| n.test_id.as_deref() != Some("sidebar-footer-remote"))
        );
        assert!(
            screen
                .texts()
                .contains(&concat!("v", env!("CARGO_PKG_VERSION")))
        );
    }
}
