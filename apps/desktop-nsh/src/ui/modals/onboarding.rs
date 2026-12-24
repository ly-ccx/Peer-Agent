//! `BotOnboarding` Frost v2 wizard modal opened from sidebar `+` (`new_bot`) or zero-Bot
//! first-run onboarding:
//! - Bind an existing local project directory (`pick_paths(OpenDialog::folders())`) OR
//!   create a managed project Bot;
//! - Quick-connect first model channel (reuse active provider or open Settings -> Providers);
//! - Pick/shuffle a live Cat Avatar (`cat_avatar.rs`) and create + activate in one click.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, overlay},
    file_dialog::OpenDialog,
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{BotAvatarModel, LlmProviderRecord},
    ui::{
        cat_avatar::{
            AvatarCornerMarker, BotAvatarSpec, CatBgTheme, CatCoat, CatMood, bot_avatar_view,
        },
        controls::{
            icon_button, neutral_badge, popover_card, primary_button, recessed_input,
            secondary_button, segmented_control, settings_row, settings_section_card,
        },
        icons::PeerIconName,
        theme::{FONT_SIZE_META, FONT_SIZE_TITLE, FrostTheme, RADIUS_PANEL, RADIUS_PILL},
    },
};

/// Callback bundle for [`bot_onboarding_modal_overlay`].
#[derive(Clone)]
pub struct OnboardingCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_open_providers: Rc<dyn Fn()>,
    pub on_create_bot: Rc<dyn Fn(String, Option<String>, BotAvatarModel)>,
}

/// Renders the Frost v2 `BotOnboarding` wizard modal overlay.
pub fn bot_onboarding_modal_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    zh: bool,
    providers: Vec<LlmProviderRecord>,
    callbacks: OnboardingCallbacks,
) -> AnyElement {
    let mode_idx = signal(0usize); // 0 = bind local folder, 1 = managed bot
    let name_sig = signal(String::new());
    let folder_sig = signal(String::new());
    let spec_sig = signal(BotAvatarSpec {
        coat: CatCoat::Calico,
        theme: CatBgTheme::Mint,
        head: crate::ui::cat_avatar::CatHeadAccessory::None,
        neck: crate::ui::cat_avatar::CatNeckAccessory::None,
    });
    let shuffle_step = signal(1usize);

    let p = theme.get().palette();
    let close_bg = Rc::clone(&callbacks.on_close);
    let close_x = Rc::clone(&callbacks.on_close);
    let close_cancel = Rc::clone(&callbacks.on_close);
    let open_prov = Rc::clone(&callbacks.on_open_providers);
    let create_cb = Rc::clone(&callbacks.on_create_bot);

    let provider_summary = providers
        .iter()
        .find(|pr| pr.is_default)
        .or_else(|| providers.first())
        .map(|pr| pr.name.clone())
        .unwrap_or_else(|| {
            if zh {
                "尚未连接模型渠道".to_owned()
            } else {
                "No model provider connected".to_owned()
            }
        });

    let external = use_context::<crate::ui::runtime_fields::RuntimeFields>().and_then(|fields| {
        fields.catalog.with(|c| {
            c.engines
                .iter()
                .find(|e| e.kind != "peer" && e.admitted)
                .map(|e| e.display_name.clone())
        })
    });
    let provider_summary = if let Some(name) = external {
        if zh {
            format!("{name} 已就绪 · Peer Core：{provider_summary}")
        } else {
            format!("{name} ready · Peer Core: {provider_summary}")
        }
    } else {
        provider_summary
    };
    let modal_card = popover_card(theme)
        .w(px(540.0))
        .rounded(px(RADIUS_PANEL))
        .p(px(20.0))
        .flex_col()
        .gap(px(16.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(if zh { "新建或绑定项目机器人" } else { "New Project Bot" })
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "绑定本地项目目录或新建托管机器人，挑一只猫猫形象即刻开始协作。"
                            } else {
                                "Bind a local repository or start a managed bot with a custom cat avatar."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(icon_button(
                    theme,
                    PeerIconName::Close,
                    14.0,
                    30.0,
                    if zh { "关闭" } else { "Close" },
                    || false,
                    move || close_x(),
                )),
        )
        .child(crate::ui::shell_wave4::feedback(theme,zh))
        // Mode switch
        .child(segmented_control(
            theme,
            mode_idx,
            vec![
                (0usize, if zh { "绑定已有项目目录" } else { "Bind local folder" }.to_owned()),
                (1usize, if zh { "新建托管机器人" } else { "Create managed bot" }.to_owned()),
            ],
        ))
        // Workspace & Name card
        .child(
            settings_section_card(
                theme,
                if zh { "工作区与名称" } else { "Workspace & Name" },
                None,
            )
            .child(settings_row(
                theme,
                if zh { "机器人名称" } else { "Bot name" },
                None,
                view().w(px(280.0)).child(recessed_input(
                    theme,
                    move || name_sig.get(),
                    if zh { "例如：前端架构助手" } else { "e.g. Frontend Architect" },
                    "onboarding-bot-name",
                    move |v| name_sig.set(v.to_owned()),
                )),
            ))
            .child(dynamic(move || {
                if mode_idx.get() != 0 {
                    return view();
                }
                settings_row(
                    theme,
                    if zh { "项目目录" } else { "Project folder" },
                    None,
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(view().w(px(195.0)).child(recessed_input(
                            theme,
                            move || folder_sig.get(),
                            "/path/to/repo",
                            "onboarding-folder-path",
                            move |v| folder_sig.set(v.to_owned()),
                        )))
                        .child(secondary_button(
                            theme,
                            if zh { "选择目录" } else { "Browse" },
                            Some(PeerIconName::FolderOpen),
                            move || {
                                let _task = spawn(async move {
                                    if let Ok(Some(paths)) =
                                        pick_paths(OpenDialog::folders()).await
                                        && let Some(first) = paths.first()
                                    {
                                        let s = first.to_string_lossy().to_string();
                                        folder_sig.set(s);
                                        if name_sig.get_untracked().trim().is_empty()
                                            && let Some(fname) =
                                                first.file_name().and_then(|f| f.to_str())
                                        {
                                            name_sig.set(fname.to_owned());
                                        }
                                    }
                                });
                            },
                        )),
                )
            })),
        )
        // Quick model channel card
        .child(
            settings_section_card(
                theme,
                if zh { "模型渠道连接" } else { "Model Channel" },
                None,
            )
            .child(settings_row(
                theme,
                provider_summary,
                Some(
                    if zh {
                        "在输入框下方切换引擎和模型"
                    } else {
                        "Switch engines and models below the input"
                    }
                    .to_owned(),
                ),
                secondary_button(
                    theme,
                    if zh { "配置模型渠道" } else { "Configure providers" },
                    Some(PeerIconName::ArrowRight),
                    move || open_prov(),
                ),
            )),
        )
        // Live Cat Avatar quick picker
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let dark = theme.get().is_dark();
            let cur = spec_sig.get();
            let mut swatches = view().flex_row().items_center().gap(px(6.0));
            for &bg in CatBgTheme::ALL {
                swatches = swatches.child(
                    crate::ui::controls::PeerButton::ghost(theme, bg.label(zh))
                        .height(22.0)
                        .padding_x(0.0)
                        .radius(RADIUS_PILL)
                        .selected_when(move || cur.theme == bg)
                        .on_press(move || spec_sig.update(|s| s.theme = bg))
                        .build()
                        .w(px(22.0))
                        .style_with(move |s| {
                            if cur.theme == bg {
                                s.outline(px(2.0))
                                    .outline_offset(px(1.5))
                                    .outline_color(pal.focus_ring)
                            } else {
                                s
                            }
                        })
                        .bg(bg.swatch_hsla())
                        .child(view()),
                );
            }
            settings_section_card(
                theme,
                if zh { "挑选猫猫形象" } else { "Pick Cat Avatar" },
                None,
            )
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(14.0))
                    .child(bot_avatar_view(
                        cur,
                        None,
                        60.0,
                        14.0,
                        dark,
                        CatMood::Smile,
                        Some("peer"),
                        None,
                        AvatarCornerMarker::None,
                        pal.paper_raised,
                        pal,
                    ))
                    .child(
                        view()
                            .flex_1()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(neutral_badge(
                                        theme,
                                        if zh {
                                            cur.coat.label_zh()
                                        } else {
                                            cur.coat.label_en()
                                        },
                                    ))
                                    .child(secondary_button(
                                        theme,
                                        if zh { "随机换一只" } else { "Shuffle" },
                                        Some(PeerIconName::Shuffle),
                                        move || {
                                            let st = shuffle_step.get_untracked();
                                            shuffle_step.set(st + 1);
                                            spec_sig.update(|s| *s = s.shuffled(st));
                                        },
                                    )),
                            )
                            .child(swatches),
                    ),
            )
        }))
        // Footer buttons
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(secondary_button(
                    theme,
                    if zh { "取消" } else { "Cancel" },
                    None,
                    move || close_cancel(),
                ))
                .child(primary_button(
                    theme,
                    if zh { "创建并激活机器人" } else { "Create & activate" },
                    Some(PeerIconName::Plus),
                    move || {
                        let raw_name = name_sig.get_untracked();
                        let display_name = if raw_name.trim().is_empty() {
                            if zh {
                                "新项目机器人".to_owned()
                            } else {
                                "New Project Bot".to_owned()
                            }
                        } else {
                            raw_name.trim().to_owned()
                        };
                        let folder = if mode_idx.get_untracked() == 0 {
                            let p_str = folder_sig.get_untracked();
                            Some(p_str.trim().to_owned())
                        } else {
                            None
                        };
                        let avatar = spec_sig.get_untracked().to_model();
                        create_cb(display_name, folder, avatar);
                    },
                )),
        );

    overlay()
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .on_cancel(move || (callbacks.on_close)())
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .child(
                    crate::ui::controls::PeerOverlayBackdrop::scrim(theme, move || close_bg())
                        .scrim_opacity(presence.scrim)
                        .interactive_when(move || presence.interactive.get())
                        .build(),
                )
                .child(presence.bind(crate::ui::controls::peer_overlay_content(modal_card))),
        )
        .into_element()
}
