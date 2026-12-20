//! Settings Center `updates` panel (ADR 61 `auto / beta / stable` borderless channel
//! switcher, version & release notes preview, check for updates, and one-click redacted
//! diagnostics JSON export excluding message bodies, absolute paths, and secrets).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, file_dialog::SaveDialog, geometry::px, prelude::*};

use crate::{
    rpc::{UpdateCenterState, UpdateChannelPreference},
    ui::{
        controls::{
            neutral_badge, primary_button, secondary_button, segmented_control_on_change,
            settings_row, settings_section_card, stat_summary_cell,
        },
        icons::PeerIconName,
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme,
            RADIUS_ROW,
        },
    },
};

/// Callback bundle for the Updates & About (`updates`) settings section.
#[derive(Clone)]
pub struct UpdatesCallbacks {
    pub on_set_channel: Rc<dyn Fn(UpdateChannelPreference)>,
    pub on_check_updates: Rc<dyn Fn()>,
    pub on_export_diagnostics: Rc<dyn Fn()>,
}

/// Renders the full-width `updates` settings section.
pub fn updates_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    updates: UpdateCenterState,
    server_version: String,
    callbacks: UpdatesCallbacks,
) -> View {
    let p = theme.get().palette();
    let channel_sig = signal(match updates.channel {
        UpdateChannelPreference::Auto => 0usize,
        UpdateChannelPreference::Beta => 1usize,
        UpdateChannelPreference::Stable => 2usize,
    });
    let channel_cb = Rc::clone(&callbacks.on_set_channel);
    let check_cb = Rc::clone(&callbacks.on_check_updates);
    let export_cb = Rc::clone(&callbacks.on_export_diagnostics);
    let exported_preview = updates.last_exported_diagnostics.clone();
    let exported_for_save = updates.last_exported_diagnostics.clone();

    view()
        .w_full()
        .flex_col()
        .gap(px(22.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if zh { "更新与关于" } else { "Updates & About" })
                                .text_size(px(FONT_SIZE_DISPLAY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "ADR 61 更新通道切换、版本发布说明与脱敏诊断包一键导出。"
                            } else {
                                "ADR 61 update channel switching, release notes, and redacted diagnostics export."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(primary_button(
                    theme,
                    if zh { "检查更新" } else { "Check for updates" },
                    Some(PeerIconName::Refresh),
                    move || check_cb(),
                )),
        )
        // 3-column summary grid
        .child(
            view()
                .w_full()
                .flex_row()
                .items_stretch()
                .gap(px(12.0))
                .child(stat_summary_cell(
                    theme,
                    if zh { "桌面端版本" } else { "Desktop version" },
                    format!("v{}", updates.current_version),
                    Some("Pure Rust NSH 0.10.1".to_owned()),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh { "本地核心版本" } else { "Peer Core version" },
                    if server_version.is_empty() {
                        format!("v{}", updates.current_version)
                    } else {
                        format!("v{server_version}")
                    },
                    updates.last_checked_label.clone(),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh { "当前更新通道" } else { "Update channel" },
                    updates.channel.as_api_str().to_uppercase(),
                    Some(if zh { "ADR 61 通道策略" } else { "ADR 61 policy" }.to_owned()),
                )),
        )
        // Update channel & release notes card
        .child(
            settings_section_card(
                theme,
                if zh { "更新通道与发布说明" } else { "Update Channel & Release Notes" },
                Some(
                    if zh {
                        "可在自动（跟随当前安装通道）、预览版（Beta）与稳定版（Stable）间无损切换。"
                    } else {
                        "Switch smoothly between Auto, Beta preview, and Stable release channels."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "更新通道" } else { "Release channel" },
                None,
                segmented_control_on_change(
                    theme,
                    channel_sig,
                    vec![
                        (0usize, if zh { "自动 (auto)" } else { "Auto" }.to_owned()),
                        (1usize, if zh { "预览版 (beta)" } else { "Beta" }.to_owned()),
                        (2usize, if zh { "稳定版 (stable)" } else { "Stable" }.to_owned()),
                    ],
                    Rc::new(move |idx| {
                        let pref = match idx {
                            1 => UpdateChannelPreference::Beta,
                            2 => UpdateChannelPreference::Stable,
                            _ => UpdateChannelPreference::Auto,
                        };
                        channel_cb(pref);
                    }),
                ),
            ))
            .child(
                view()
                    .w_full()
                    .p(px(14.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(p.paper_sunken)
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(if zh { "发布说明预览" } else { "Release notes" })
                                    .text_size(px(FONT_SIZE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.graphite_base),
                            )
                            .child(neutral_badge(
                                theme,
                                updates
                                    .latest_version
                                    .clone()
                                    .unwrap_or_else(|| updates.current_version.clone()),
                            )),
                    )
                    .child(
                        text(updates.release_notes)
                            .text_size(px(FONT_SIZE_BODY))
                            .text_color(p.graphite_soft),
                    ),
            ),
        )
        // Redacted diagnostics JSON export card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "脱敏诊断信息导出"
                } else {
                    "Redacted Diagnostics Export"
                },
                Some(
                    if zh {
                        "导出结构化 JSON 诊断包，严格排除对话正文、本机绝对路径与任何 API 密钥或令牌。"
                    } else {
                        "Exports a structured JSON diagnostics bundle strictly stripped of message content, absolute paths, and secrets."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "生成脱敏诊断 JSON" } else { "Generate redacted JSON" },
                Some(
                    if zh {
                        "仅包含版本号、平台架构、计数摘要与沙箱/远程开关状态"
                    } else {
                        "Includes versions, OS arch, counts, and sandbox/remote status only"
                    }
                    .to_owned(),
                ),
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(secondary_button(
                        theme,
                        if zh { "导出脱敏诊断包" } else { "Export diagnostics" },
                        Some(PeerIconName::Download),
                        move || {
                            export_cb();
                        },
                    ))
                    .when_some(exported_for_save, |row, json_text| {
                        row.child(secondary_button(
                            theme,
                            if zh { "另存为 JSON 文件" } else { "Save JSON file" },
                            Some(PeerIconName::FileText),
                            move || {
                                let payload = json_text.clone();
                                let _task = spawn(async move {
                                    let dialog = SaveDialog::new().file_name(
                                        "peer-agent-diagnostics-redacted.json",
                                    );
                                    if let Ok(Some(path)) = pick_save_path(dialog).await {
                                        let _ = std::fs::write(path, payload);
                                    }
                                });
                            },
                        ))
                    }),
            ))
            .when_some(exported_preview, |card, json_str| {
                card.child(
                    view()
                        .w_full()
                        .p(px(12.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(p.paper_sunken)
                        .child(
                            text(json_str)
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_base),
                        ),
                )
            }),
        )
}
