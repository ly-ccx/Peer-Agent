//! Settings Center `updates` panel:
//! - Live native `nsh-updater = "=0.10.1"` download / Ed25519 signature verification /
//!   zstd delta-first + full-fallback / graceful `peer-native` shutdown + restart UX;
//! - ADR 61 `auto / beta / stable` borderless channel switcher with one-way graduation receipt;
//! - Passive macOS Full Disk Access drag-guide card (`FdaDragGuideCard`);
//! - One-click redacted diagnostics JSON export excluding message bodies, paths, and secrets.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::View,
    file_dialog::SaveDialog,
    geometry::{px, relative},
    prelude::*,
};

use crate::{
    platform::permissions::OsPermissionSnapshot,
    rpc::{UpdateCenterState, UpdateChannelPreference},
    ui::{
        controls::{
            neutral_badge, primary_button, secondary_button, segmented_control_on_change,
            settings_row, settings_section_card, stat_summary_cell,
        },
        fda_guide::{FdaGuideAction, fda_drag_guide_card},
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme,
            RADIUS_PILL, RADIUS_ROW, StatusTone,
        },
    },
    updater::{UpdaterPhase, UpdaterSnapshot},
};

/// Callback bundle for the Updates & About (`updates`) settings section.
#[derive(Clone)]
pub struct UpdatesCallbacks {
    pub on_set_channel: Rc<dyn Fn(UpdateChannelPreference)>,
    pub on_check_updates: Rc<dyn Fn()>,
    pub on_download_update: Rc<dyn Fn(bool)>,
    pub on_install_and_restart: Rc<dyn Fn()>,
    pub on_fda_action: Rc<dyn Fn(FdaGuideAction)>,
    pub on_export_diagnostics: Rc<dyn Fn()>,
}

fn updater_phase_tone(phase: UpdaterPhase) -> StatusTone {
    match phase {
        UpdaterPhase::ReadyToRestart | UpdaterPhase::UpToDate => StatusTone::Good,
        UpdaterPhase::DownloadingDelta
        | UpdaterPhase::FallbackFull
        | UpdaterPhase::DownloadingFull
        | UpdaterPhase::Verifying
        | UpdaterPhase::Available => StatusTone::Active,
        UpdaterPhase::Stalled => StatusTone::Warn,
        UpdaterPhase::Error => StatusTone::Danger,
        UpdaterPhase::Idle | UpdaterPhase::Checking | UpdaterPhase::Installing => {
            StatusTone::Neutral
        }
    }
}

/// Renders the full-width `updates` settings section.
#[allow(clippy::too_many_arguments)]
pub fn updates_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    updates: UpdateCenterState,
    updater: UpdaterSnapshot,
    os_permissions: OsPermissionSnapshot,
    server_version: String,
    callbacks: UpdatesCallbacks,
) -> View {
    let cur_theme = theme.get();
    let p = cur_theme.palette();
    let channel_sig = signal(match updates.channel {
        UpdateChannelPreference::Auto => 0usize,
        UpdateChannelPreference::Beta => 1usize,
        UpdateChannelPreference::Stable => 2usize,
    });
    let channel_cb = Rc::clone(&callbacks.on_set_channel);
    let check_cb = Rc::clone(&callbacks.on_check_updates);
    let dl_cb = Rc::clone(&callbacks.on_download_update);
    let retry_full_cb = Rc::clone(&callbacks.on_download_update);
    let restart_cb = Rc::clone(&callbacks.on_install_and_restart);
    let fda_cb = Rc::clone(&callbacks.on_fda_action);
    let export_cb = Rc::clone(&callbacks.on_export_diagnostics);
    let exported_preview = updates.last_exported_diagnostics.clone();
    let exported_for_save = updates.last_exported_diagnostics.clone();

    let phase_tone = updater_phase_tone(updater.phase);
    let stage_text = updater.stage_label(zh);
    let pct = updater.percent();
    let target_version = updater
        .available_version
        .clone()
        .or_else(|| updates.latest_version.clone())
        .unwrap_or_else(|| updates.current_version.clone());

    let verify_badge_text = if updater.signature_verified {
        if zh {
            "Ed25519 验签通过"
        } else {
            "Ed25519 verified"
        }
    } else if updater.phase == UpdaterPhase::Error {
        if zh {
            "验签/校验受阻"
        } else {
            "Verification blocked"
        }
    } else {
        if zh {
            "Ed25519 强制验签"
        } else {
            "Ed25519 enforced"
        }
    };

    let transfer_mode_text = if updater.fell_back_to_full {
        if zh {
            "已自动回退整包"
        } else {
            "Full archive fallback"
        }
    } else if updater.used_delta {
        if zh {
            "zstd 差分补丁"
        } else {
            "zstd binary delta"
        }
    } else if updater.delta_available {
        if zh {
            "支持 zstd 差分"
        } else {
            "zstd delta ready"
        }
    } else {
        if zh {
            "手动触发下载 (auto_download=false)"
        } else {
            "Manual download (auto_download=false)"
        }
    };

    let graduation_badge = updater.graduated_to_stable.then_some(if zh {
        "ADR 61 已单向毕业至正式版"
    } else {
        "ADR 61 graduated to Stable"
    });

    let progress_ratio = (pct / 100.0).clamp(0.0, 1.0);
    let show_progress_strip = matches!(
        updater.phase,
        UpdaterPhase::DownloadingDelta
            | UpdaterPhase::FallbackFull
            | UpdaterPhase::DownloadingFull
            | UpdaterPhase::Verifying
            | UpdaterPhase::Stalled
            | UpdaterPhase::ReadyToRestart
    );

    let sha_short = updater.verified_sha256.as_deref().map(|s| {
        let head: String = s.chars().take(16).collect();
        format!("sha256:{head}...")
    });

    // Primary updater action button reflecting authoritative UpdaterPhase
    let mut updater_actions = view().flex_row().items_center().flex_wrap().gap(px(8.0));
    match updater.phase {
        UpdaterPhase::ReadyToRestart => {
            updater_actions = updater_actions.child(primary_button(
                theme,
                if zh {
                    "优雅关闭核心并重启安装"
                } else {
                    "Stop Core & Restart to Install"
                },
                Some(PeerIconName::Check),
                move || restart_cb(),
            ));
        }
        UpdaterPhase::Available => {
            updater_actions = updater_actions.child(primary_button(
                theme,
                if zh {
                    "下载已验签更新"
                } else {
                    "Download Verified Update"
                },
                Some(PeerIconName::Download),
                move || dl_cb(false),
            ));
        }
        UpdaterPhase::Stalled | UpdaterPhase::Error => {
            updater_actions = updater_actions
                .child(primary_button(
                    theme,
                    if zh { "重试下载" } else { "Retry Download" },
                    Some(PeerIconName::Refresh),
                    move || dl_cb(false),
                ))
                .child(secondary_button(
                    theme,
                    if zh {
                        "回退整包下载"
                    } else {
                        "Fallback Full Package"
                    },
                    Some(PeerIconName::Package),
                    move || retry_full_cb(true),
                ));
        }
        _ => {}
    }

    let check_cb_header = Rc::clone(&check_cb);
    let updater_card = settings_section_card(
        theme,
        if zh {
            "更新通道与发布说明"
        } else {
            "Update Channel & Release Notes"
        },
        Some(
            if zh {
                "nsh-updater 纯 Rust Ed25519 强制验签 + zstd 差分优先 + 失败自动回退整包；静默检更绝不私自下载，重启前优雅关闭 peer-native 完成 WAL checkpoint。"
            } else {
                "nsh-updater pure-Rust Ed25519 verification, zstd delta-first with automatic full fallback, manual download consent, and graceful peer-native shutdown before restart."
            }
            .to_owned(),
        ),
    )
    .child(settings_row(
        theme,
        if zh { "更新通道" } else { "Release channel" },
        Some(
            if zh {
                "预发布版本在自动模式下优先探测正式版以实现单向毕业"
            } else {
                "Auto probes Stable first on prerelease builds for one-way graduation"
            }
            .to_owned(),
        ),
        segmented_control_on_change(
            theme,
            channel_sig,
            vec![
                (0usize, if zh { "自动 (auto)" } else { "Auto" }.to_owned()),
                (
                    1usize,
                    if zh { "预览版 (beta)" } else { "Beta" }.to_owned(),
                ),
                (
                    2usize,
                    if zh { "稳定版 (stable)" } else { "Stable" }.to_owned(),
                ),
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
            .gap(px(10.0))
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(peer_icon(
                                PeerIconName::StatusDot,
                                8.0,
                                p.status_color(phase_tone),
                            ))
                            .child(
                                text(format!("v{target_version} · {stage_text}"))
                                    .text_size(px(FONT_SIZE_BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.graphite_base),
                            )
                            .child(neutral_badge(theme, verify_badge_text.to_owned()))
                            .child(neutral_badge(theme, transfer_mode_text.to_owned()))
                            .when_some(graduation_badge, |row, label| {
                                row.child(
                                    view()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(p.state_success_soft)
                                        .child(
                                            text(label)
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.state_success),
                                        ),
                                )
                            }),
                    )
                    .child(updater_actions),
            )
            .when(show_progress_strip, |box_v| {
                let fill_ratio = progress_ratio.clamp(0.02, 1.0);
                box_v.child(
                    view()
                        .w_full()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            view()
                                .w_full()
                                .h(px(6.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(p.slider_track)
                                .overflow_hidden()
                                .child(
                                    view()
                                        .w(relative(fill_ratio))
                                        .h(px(6.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(if updater.phase == UpdaterPhase::ReadyToRestart {
                                            p.state_success
                                        } else {
                                            p.slider_fill
                                        }),
                                ),
                        )
                        .child(
                            view()
                                .w_full()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    text(format!(
                                        "{} / {} ({:.1}%) · {}",
                                        updater.downloaded_mb_label(),
                                        updater.total_mb_label(),
                                        pct,
                                        updater.speed_mb_s_label(),
                                    ))
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_soft),
                                )
                                .when_some(sha_short.clone(), |r, digest| {
                                    r.child(
                                        text(digest)
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(p.graphite_soft),
                                    )
                                }),
                        ),
                )
            })
            .when_some(updater.error.clone(), |box_v, err_msg| {
                box_v.child(
                    text(err_msg)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.state_danger),
                )
            })
            .child(
                text(
                    updater
                        .release_notes
                        .unwrap_or(updates.release_notes),
                )
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
            ),
    );

    view()
        .w_full()
        .flex_col()
        .gap(px(18.0))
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
                                "ADR 61 更新通道切换、nsh-updater Ed25519 验签更新与 macOS 权限引导。"
                            } else {
                                "ADR 61 update channel switching, nsh-updater Ed25519 updates, and macOS permissions guide."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(primary_button(
                    theme,
                    if zh { "检查更新" } else { "Check for updates" },
                    Some(PeerIconName::Refresh),
                    move || check_cb_header(),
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
                    Some(
                        if updater.graduated_to_stable {
                            if zh {
                                "ADR 61 · 已毕业至 Stable"
                            } else {
                                "ADR 61 · Graduated"
                            }
                        } else if zh {
                            "ADR 61 通道策略"
                        } else {
                            "ADR 61 policy"
                        }
                        .to_owned(),
                    ),
                )),
        )
        .child(updater_card)
        // Passive macOS Full Disk Access permission & drag-guide card
        .child(fda_drag_guide_card(
            &os_permissions,
            cur_theme,
            zh,
            false,
            move |act| fda_cb(act),
        ))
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
