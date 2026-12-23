//! Workbench `Pages` tab (`page.*` RPC):
//! - Lists versioned Pages;
//! - Renders Page body (Markdown or offline HTML Canvas);
//! - Revision selector & revision-to-revision Diff comparison;
//! - Hosts full-width expansion of offline HTML/SVG Canvas clicked from chat (`在工作现场展开`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        ExpandedCanvasArtifact, WorkbenchPageDetail, WorkbenchPageSummary,
        build_simple_unified_diff,
    },
    ui::{
        airspace::OverlayAirspaceCoordinator,
        canvas::inline_canvas_card_rc,
        controls::{neutral_badge, raised_section_card, secondary_button},
        conversation::markdown::rich_markdown_view,
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP},
        workbench::{
            diff_view::{DiffDisplayMode, virtualized_diff_view},
            feedback::ActiveSelectionDraft,
        },
    },
};

/// Renders the Workbench `Pages` view (versioned Pages + revision diff + full-width Canvas host).
#[allow(clippy::too_many_arguments)]
pub fn workbench_pages_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    pages: &[WorkbenchPageSummary],
    active_page: Option<&WorkbenchPageDetail>,
    expanded_canvas: Option<&ExpandedCanvasArtifact>,
    airspace: OverlayAirspaceCoordinator,
    on_select_page: Rc<dyn Fn(String)>,
    on_select_feedback: Rc<dyn Fn(ActiveSelectionDraft)>,
    on_open_link: Rc<dyn Fn(String)>,
) -> View {
    let p = theme.get().palette();
    let hover_bg = p.paper_hover;
    let compare_rev = signal(active_page.and_then(|ap| ap.comparing_revision));
    let diff_mode = signal(DiffDisplayMode::Unified);
    let diff_sel = signal(Option::<(usize, usize)>::None);

    let mut col = view().flex_col().gap(px(10.0));

    // Full-width offline HTML/SVG Canvas expansion host from Wave 2 chat `在工作现场展开`
    if let Some(canvas_art) = expanded_canvas {
        col = col.child(
            raised_section_card(theme)
                .p(px(10.0))
                .flex_col()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(strings.wb_pages_canvas_host)
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(neutral_badge(theme, canvas_art.title.clone())),
                )
                .child(inline_canvas_card_rc(
                    theme,
                    strings,
                    canvas_art.title.clone(),
                    canvas_art.file_label.clone(),
                    canvas_art.content.clone(),
                    canvas_art.is_svg,
                    true,
                    airspace,
                    None,
                )),
        );
    }

    // Versioned Pages list
    if !pages.is_empty() {
        let mut list_row = view().flex_row().flex_wrap().gap(px(6.0));
        let active_id = active_page.map(|ap| ap.summary.id.as_str());
        for page in pages {
            let is_cur = active_id == Some(page.id.as_str());
            let cb = Rc::clone(&on_select_page);
            let pid = page.id.clone();
            let _ = hover_bg;
            list_row = list_row.child(
                crate::ui::controls::peer_pressable(theme, page.title.clone(), move || {
                    cb(pid.clone())
                })
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(RADIUS_CHIP))
                .bg(if is_cur { p.keycap_bg } else { p.control_fill })
                .hover(move |s| {
                    if is_cur {
                        s.opacity(0.9)
                    } else {
                        s.bg(theme.get().palette().control_hover)
                    }
                })
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .child(
                    text(page.title.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_cur { p.keycap_fg } else { p.graphite_base }),
                )
                .child(
                    text(format!("r{}", page.revision))
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(if is_cur { p.keycap_fg } else { p.graphite_soft }),
                ),
            );
        }
        col = col.child(list_row);
    }

    // Active Page body & multi-revision Diff comparison
    if let Some(detail) = active_page {
        let detail_cloned = detail.clone();
        let mut rev_bar = view()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap(px(6.0))
            .child(peer_icon(PeerIconName::History, 13.0, p.graphite_soft))
            .child(
                text(strings.wb_pages_revisions)
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft),
            );

        for rev in &detail.revisions {
            let rnum = rev.revision;
            let label = format!("r{rnum}");
            rev_bar = rev_bar.child(secondary_button(theme, label, None, move || {
                if compare_rev.get_untracked() == Some(rnum) {
                    compare_rev.set(None);
                } else {
                    compare_rev.set(Some(rnum));
                }
            }));
        }

        let fb_cb = Rc::clone(&on_select_feedback);
        let link_cb = Rc::clone(&on_open_link);

        col = col.child(
            raised_section_card(theme)
                .p(px(11.0))
                .flex_col()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(detail.summary.title.clone())
                                .text_size(px(FONT_SIZE_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(neutral_badge(
                            theme,
                            format!("rev {}", detail.summary.revision),
                        )),
                )
                .when(!detail.revisions.is_empty(), |v| v.child(rev_bar))
                .child(dynamic(move || {
                    if let Some(cmp_r) = compare_rev.get()
                        && let Some(old_rev) =
                            detail_cloned.revisions.iter().find(|r| r.revision == cmp_r)
                    {
                        let patch = build_simple_unified_diff(
                            &format!("{}.md", detail_cloned.summary.id),
                            &old_rev.content,
                            &detail_cloned.content,
                        );
                        let patch_sig = signal(patch);
                        return view().h(px(280.0)).flex_col().child(virtualized_diff_view(
                            theme,
                            strings,
                            format!(
                                "{} (r{} vs r{})",
                                detail_cloned.summary.title,
                                old_rev.revision,
                                detail_cloned.summary.revision
                            ),
                            patch_sig,
                            diff_mode,
                            diff_sel,
                            Rc::clone(&fb_cb),
                        ));
                    }

                    rich_markdown_view(
                        theme,
                        strings,
                        &detail_cloned.content,
                        false,
                        airspace,
                        Rc::clone(&link_cb),
                        None,
                    )
                })),
        );
    }

    view()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(scroll().flex_1().child(col))
}
