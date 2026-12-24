//! Live flicker-free `CatAvatarWorkshop` (`CatAvatarWorkshop.tsx` 1:1) built directly
//! on Wave 1 byte-identical [`crate::ui::cat_avatar`]:
//! - 8 coats (`CatCoat::ALL`), 8 soft-pastel theme backgrounds (`CatBgTheme::ALL`, syncing
//!   bubble theme accent color), 5 live expressions (`CatMood::ALL`), 8 head & 7 neck accessories;
//! - Randomize (`随机搭配`) shuffle button;
//! - Custom static image upload via `nsh_core::element::pick_images` with honest static notice;
//! - The corner badge reflects this bot's bound execution engine.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, file_dialog::OpenDialog, geometry::px, prelude::*};

use crate::ui::{
    cat_avatar::{
        AvatarCornerMarker, BotAvatarSpec, CatBgTheme, CatCoat, CatHeadAccessory, CatMood,
        CatNeckAccessory, bot_avatar_view,
    },
    controls::{neutral_badge, raised_section_card, secondary_button, segmented_control},
    icons::{PeerIconName, peer_icon},
    theme::{FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme, RADIUS_INSET, RADIUS_PILL},
};

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Pure-Rust base64 encoder for uploaded static avatar data URLs (zero extra crates).
pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        let idx = |shift: u32| BASE64_ALPHABET[((n >> shift) & 0x3F) as usize] as char;
        out.push(idx(18));
        out.push(idx(12));
        if chunk.len() > 1 {
            out.push(idx(6));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(idx(0));
        } else {
            out.push('=');
        }
    }
    out
}

/// Renders the live interactive `CatAvatarWorkshop` inside a Frost v2 paper card.
#[allow(clippy::too_many_arguments)]
pub fn cat_avatar_workshop_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    spec_sig: Signal<BotAvatarSpec>,
    custom_image_sig: Signal<Option<String>>,
    bot_executor_kind: Option<String>,
    bot_manifest_id: Option<String>,
    on_spec_changed: Rc<dyn Fn(BotAvatarSpec)>,
    on_custom_image_changed: Rc<dyn Fn(Option<String>)>,
) -> View {
    let part_tab = signal(0usize);
    let mood_sig = signal(CatMood::Idle);
    let shuffle_step = signal(1usize);

    let spec_cb_shuffle = Rc::clone(&on_spec_changed);
    let spec_cb_colors = Rc::clone(&on_spec_changed);
    let spec_cb_parts = Rc::clone(&on_spec_changed);
    let spec_cb_clear = Rc::clone(&on_spec_changed);
    let img_cb_upload = Rc::clone(&on_custom_image_changed);
    let img_cb_reset = Rc::clone(&on_custom_image_changed);

    let exec_kind_hero = bot_executor_kind;
    let manifest_hero = bot_manifest_id;

    raised_section_card(theme)
        .w_full()
        .p(px(16.0))
        .flex_col()
        .gap(px(14.0))
        // Hero live preview + shuffle
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let dark = theme.get().is_dark();
            let cur_spec = spec_sig.get();
            let cur_img = custom_image_sig.get();
            let cur_mood = mood_sig.get();
            let is_photo = cur_img.is_some();

            let portrait = bot_avatar_view(
                cur_spec,
                cur_img.as_deref(),
                84.0,
                16.0,
                dark,
                cur_mood,
                exec_kind_hero.as_deref(),
                manifest_hero.as_deref(),
                AvatarCornerMarker::None,
                pal.paper_raised,
                pal,
            );

            let coat_title = if is_photo {
                if zh {
                    "自定义静态头像"
                } else {
                    "Custom static photo"
                }
                .to_owned()
            } else if zh {
                cur_spec.coat.label_zh().to_owned()
            } else {
                cur_spec.coat.label_en().to_owned()
            };

            let shuffle_cb = Rc::clone(&spec_cb_shuffle);
            let clear_cb = Rc::clone(&spec_cb_clear);
            let upload_cb = Rc::clone(&img_cb_upload);
            let reset_cb = Rc::clone(&img_cb_reset);

            let mut equipped_row = view().flex_row().flex_wrap().items_center().gap(px(6.0));
            if !is_photo {
                if cur_spec.head != CatHeadAccessory::None {
                    let rm_head_cb = Rc::clone(&clear_cb);
                    equipped_row = equipped_row.child(
                        crate::ui::controls::PeerButton::secondary(theme, cur_spec.head.label(zh))
                            .height(22.0)
                            .padding_x(8.0)
                            .radius(RADIUS_PILL)
                            .icon_leading(PeerIconName::Close, 10.0)
                            .on_press(move || {
                                let mut next = spec_sig.get_untracked();
                                next.head = CatHeadAccessory::None;
                                spec_sig.set(next);
                                rm_head_cb(next);
                            })
                            .build(),
                    );
                }
                if cur_spec.neck != CatNeckAccessory::None {
                    let rm_neck_cb = Rc::clone(&clear_cb);
                    equipped_row = equipped_row.child(
                        crate::ui::controls::PeerButton::secondary(theme, cur_spec.neck.label(zh))
                            .height(22.0)
                            .padding_x(8.0)
                            .radius(RADIUS_PILL)
                            .icon_leading(PeerIconName::Close, 10.0)
                            .on_press(move || {
                                let mut next = spec_sig.get_untracked();
                                next.neck = CatNeckAccessory::None;
                                spec_sig.set(next);
                                rm_neck_cb(next);
                            })
                            .build(),
                    );
                }
            }

            view()
                .w_full()
                .flex_col()
                .gap(px(12.0))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(14.0))
                        .child(portrait)
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            text(coat_title)
                                                .text_size(px(FONT_SIZE_TITLE))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.graphite_base),
                                        )
                                        .child(neutral_badge(
                                            theme,
                                            if zh {
                                                format!("气泡色 · {}", cur_spec.theme.label(true))
                                            } else {
                                                format!("Bubble · {}", cur_spec.theme.label(false))
                                            },
                                        )),
                                )
                                .child(equipped_row)
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(secondary_button(
                                            theme,
                                            if zh { "随机搭配" } else { "Randomize" },
                                            Some(PeerIconName::Shuffle),
                                            move || {
                                                let step = shuffle_step.get_untracked();
                                                shuffle_step.set(step + 1);
                                                let next = spec_sig.get_untracked().shuffled(step);
                                                custom_image_sig.set(None);
                                                spec_sig.set(next);
                                                shuffle_cb(next);
                                            },
                                        ))
                                        .child(secondary_button(
                                            theme,
                                            if zh {
                                                "上传静态头像"
                                            } else {
                                                "Upload image"
                                            },
                                            Some(PeerIconName::Image),
                                            move || {
                                                let cb = Rc::clone(&upload_cb);
                                                let _task = spawn(async move {
                                                    if let Ok(Some(paths)) =
                                                        pick_paths(OpenDialog::files()).await
                                                        && let Some(path) = paths.first()
                                                    {
                                                        let path =
                                                            path.to_string_lossy().into_owned();
                                                        if custom_image_sig
                                                            .try_set(Some(path.clone()))
                                                        {
                                                            cb(Some(path));
                                                        }
                                                    }
                                                });
                                            },
                                        ))
                                        .when(is_photo, |r| {
                                            r.child(secondary_button(
                                                theme,
                                                if zh {
                                                    "恢复猫猫头像"
                                                } else {
                                                    "Use cat avatar"
                                                },
                                                None,
                                                move || {
                                                    custom_image_sig.set(None);
                                                    reset_cb(None);
                                                },
                                            ))
                                        }),
                                ),
                        ),
                )
                .when(is_photo, |v| {
                    v.child(
                        text(if zh {
                            "上传的照片保持静态显示。"
                        } else {
                            "Uploaded photos stay static."
                        })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(pal.graphite_soft),
                    )
                })
        }))
        // 8 Theme Background Color Swatches (syncs chat bubble theme accent)
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let cur_bg = spec_sig.get().theme;
            let mut swatches = view().w_full().flex_row().items_center().gap(px(8.0));
            for &bg_opt in CatBgTheme::ALL {
                let selected = bg_opt == cur_bg;
                let cb = Rc::clone(&spec_cb_colors);
                let label = bg_opt.label(zh);
                swatches = swatches.child(
                    crate::ui::controls::peer_pressable(theme, label, move || {
                        let mut next = spec_sig.get_untracked();
                        next.theme = bg_opt;
                        custom_image_sig.set(None);
                        spec_sig.set(next);
                        cb(next);
                    })
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(bg_opt.swatch_hsla())
                    .items_center()
                    .justify_center()
                    .style_with(move |s| {
                        if selected {
                            s.outline(px(2.0))
                                .outline_offset(px(2.0))
                                .outline_color(pal.focus_ring)
                        } else {
                            s
                        }
                    })
                    .tooltip(
                        view()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(crate::ui::theme::RADIUS_SM))
                            .bg(move || theme.get().palette().paper_raised)
                            .child(
                                text(label)
                                    .text_size(px(crate::ui::theme::FONT_SIZE_META))
                                    .text_color(move || theme.get().palette().graphite_base),
                            ),
                    )
                    .when(selected, |v| {
                        v.child(peer_icon(PeerIconName::Check, 13.0, pal.qr_bg))
                    }),
                );
            }
            view()
                .w_full()
                .flex_col()
                .gap(px(6.0))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(if zh {
                                "主题背景色"
                            } else {
                                "Theme backdrop"
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.graphite_soft),
                        )
                        .child(
                            text(if zh {
                                format!("同步气泡主题色 · {}", cur_bg.label(true))
                            } else {
                                format!("Syncs bubble color · {}", cur_bg.label(false))
                            })
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(pal.graphite_fade),
                        ),
                )
                .child(swatches)
        }))
        // 5 Mood Expressions Strip
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let cur_mood = mood_sig.get();
            let mut row = view().w_full().flex_row().flex_wrap().gap(px(6.0));
            for &mood in CatMood::ALL {
                let active = mood == cur_mood;
                let lbl = if zh { mood.label_zh() } else { mood.label_en() };
                row = row.child(
                    if active {
                        crate::ui::controls::PeerButton::primary(theme, lbl)
                    } else {
                        crate::ui::controls::PeerButton::secondary(theme, lbl)
                    }
                    .height(28.0)
                    .padding_x(10.0)
                    .radius(RADIUS_PILL)
                    .selected_when(move || active)
                    .on_press(move || mood_sig.set(mood))
                    .build(),
                );
            }
            view()
                .w_full()
                .flex_col()
                .gap(px(6.0))
                .child(
                    text(if zh {
                        "实时表情预览"
                    } else {
                        "Live expression preview"
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.graphite_soft),
                )
                .child(row)
        }))
        // Part tabs (Coat / Head / Neck)
        .child(segmented_control(
            theme,
            part_tab,
            vec![
                (0usize, if zh { "毛色 (8)" } else { "Coat (8)" }.to_owned()),
                (1usize, if zh { "头饰 (8)" } else { "Head (8)" }.to_owned()),
                (2usize, if zh { "颈饰 (7)" } else { "Neck (7)" }.to_owned()),
            ],
        ))
        // Interactive parts grid
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let dark = theme.get().is_dark();
            let cur = spec_sig.get();
            let cur_mood = mood_sig.get();
            let tab = part_tab.get();
            let mut grid = view().w_full().flex_row().flex_wrap().gap(px(8.0));

            match tab {
                0 => {
                    for &coat in CatCoat::ALL {
                        let selected = coat == cur.coat && custom_image_sig.get().is_none();
                        let cb = Rc::clone(&spec_cb_parts);
                        let tile_spec = BotAvatarSpec { coat, ..cur };
                        let lbl = if zh { coat.label_zh() } else { coat.label_en() };
                        grid = grid.child(
                            crate::ui::controls::PeerSelectableRow::new(
                                theme,
                                crate::ui::controls::RowSurface::Paper,
                                lbl,
                            )
                            .selected(selected)
                            .radius(RADIUS_INSET)
                            .on_press(move || {
                                let mut next = spec_sig.get_untracked();
                                next.coat = coat;
                                custom_image_sig.set(None);
                                spec_sig.set(next);
                                cb(next);
                            })
                            .build()
                            .w(px(88.0))
                            .p(px(8.0))
                            .style_with(move |s| {
                                if selected {
                                    s.outline(px(2.0))
                                        .outline_offset(px(1.0))
                                        .outline_color(pal.focus_ring)
                                } else {
                                    s
                                }
                            })
                            .bg(if selected {
                                pal.control_fill
                            } else {
                                pal.paper_sunken
                            })
                            .flex_col()
                            .items_center()
                            .gap(px(5.0))
                            .child(bot_avatar_view(
                                tile_spec,
                                None,
                                44.0,
                                10.0,
                                dark,
                                cur_mood,
                                None,
                                None,
                                AvatarCornerMarker::None,
                                pal.paper_sunken,
                                pal,
                            ))
                            .child(
                                text(lbl)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(pal.graphite_base),
                            ),
                        );
                    }
                }
                1 => {
                    for &head in CatHeadAccessory::ALL {
                        let selected = head == cur.head;
                        let cb = Rc::clone(&spec_cb_parts);
                        let tile_spec = BotAvatarSpec { head, ..cur };
                        let lbl = head.label(zh);
                        grid = grid.child(
                            crate::ui::controls::PeerSelectableRow::new(
                                theme,
                                crate::ui::controls::RowSurface::Paper,
                                lbl,
                            )
                            .selected(selected)
                            .radius(RADIUS_INSET)
                            .on_press(move || {
                                let mut next = spec_sig.get_untracked();
                                next.head = head;
                                custom_image_sig.set(None);
                                spec_sig.set(next);
                                cb(next);
                            })
                            .build()
                            .w(px(88.0))
                            .p(px(8.0))
                            .style_with(move |s| {
                                if selected {
                                    s.outline(px(2.0))
                                        .outline_offset(px(1.0))
                                        .outline_color(pal.focus_ring)
                                } else {
                                    s
                                }
                            })
                            .bg(if selected {
                                pal.control_fill
                            } else {
                                pal.paper_sunken
                            })
                            .flex_col()
                            .items_center()
                            .gap(px(5.0))
                            .child(bot_avatar_view(
                                tile_spec,
                                None,
                                44.0,
                                10.0,
                                dark,
                                cur_mood,
                                None,
                                None,
                                AvatarCornerMarker::None,
                                pal.paper_sunken,
                                pal,
                            ))
                            .child(
                                text(lbl)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(pal.graphite_base),
                            ),
                        );
                    }
                }
                _ => {
                    for &neck in CatNeckAccessory::ALL {
                        let selected = neck == cur.neck;
                        let cb = Rc::clone(&spec_cb_parts);
                        let tile_spec = BotAvatarSpec { neck, ..cur };
                        let lbl = neck.label(zh);
                        grid = grid.child(
                            crate::ui::controls::PeerSelectableRow::new(
                                theme,
                                crate::ui::controls::RowSurface::Paper,
                                lbl,
                            )
                            .selected(selected)
                            .radius(RADIUS_INSET)
                            .on_press(move || {
                                let mut next = spec_sig.get_untracked();
                                next.neck = neck;
                                custom_image_sig.set(None);
                                spec_sig.set(next);
                                cb(next);
                            })
                            .build()
                            .w(px(88.0))
                            .p(px(8.0))
                            .style_with(move |s| {
                                if selected {
                                    s.outline(px(2.0))
                                        .outline_offset(px(1.0))
                                        .outline_color(pal.focus_ring)
                                } else {
                                    s
                                }
                            })
                            .bg(if selected {
                                pal.control_fill
                            } else {
                                pal.paper_sunken
                            })
                            .flex_col()
                            .items_center()
                            .gap(px(5.0))
                            .child(bot_avatar_view(
                                tile_spec,
                                None,
                                44.0,
                                10.0,
                                dark,
                                cur_mood,
                                None,
                                None,
                                AvatarCornerMarker::None,
                                pal.paper_sunken,
                                pal,
                            ))
                            .child(
                                text(lbl)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(pal.graphite_base),
                            ),
                        );
                    }
                }
            }
            grid
        }))
}
