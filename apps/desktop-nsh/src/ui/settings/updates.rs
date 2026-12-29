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
        icons::PeerIconName,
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
    pub on_auto_check: Rc<dyn Fn(bool)>,
    pub on_check_updates: Rc<dyn Fn()>,
    pub on_download_update: Rc<dyn Fn(bool)>,
    pub on_install_and_restart: Rc<dyn Fn()>,
    pub on_fda_action: Rc<dyn Fn(FdaGuideAction)>,
    pub on_export_diagnostics: Rc<dyn Fn()>,
}

fn updater_phase_tone(phase: UpdaterPhase) -> StatusTone {
    match phase {
        UpdaterPhase::ReadyToRestart | UpdaterPhase::UpToDate => StatusTone::Success,
        UpdaterPhase::DownloadingDelta
        | UpdaterPhase::FallbackFull
        | UpdaterPhase::DownloadingFull
        | UpdaterPhase::Verifying
        | UpdaterPhase::Available => StatusTone::Running,
        UpdaterPhase::Stalled => StatusTone::Warning,
        UpdaterPhase::Error => StatusTone::Error,
        UpdaterPhase::Idle | UpdaterPhase::Checking | UpdaterPhase::Installing => StatusTone::Idle,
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
    let updater_ready = updater.phase == UpdaterPhase::ReadyToRestart;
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
    let export_path = updates.export_path;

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
            "增量差分补丁"
        } else {
            "Incremental delta"
        }
    } else if updater.delta_available {
        if zh {
            "支持增量差分"
        } else {
            "Incremental delta ready"
        }
    } else {
        if zh {
            "手动确认下载"
        } else {
            "Manual download"
        }
    };

    let graduation_badge = updater.graduated_to_stable.then_some(if zh {
        "已自动切换至正式版通道"
    } else {
        "Automatically graduated to Stable"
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
    let auto = updater.auto_check_enabled;
    updater_actions = updater_actions.child(secondary_button(
        theme,
        match (auto, zh) {
            (true, true) => "关闭自动检查",
            (false, true) => "开启自动检查",
            (true, false) => "Disable automatic checks",
            (false, false) => "Enable automatic checks",
        },
        None,
        move || (callbacks.on_auto_check)(!auto),
    ));
    match updater.phase {
        UpdaterPhase::ReadyToRestart if !crate::updater::restart_supported() => {
            updater_actions = updater_actions.child(
                text(if zh {
                    "请使用系统包管理器更新，或下载安装新版安装包。"
                } else {
                    "Update through your package manager or download the latest installer."
                })
                .text_size(px(FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_base),
            );
        }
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
        UpdaterPhase::Stalled | UpdaterPhase::Error
            if updater.signature_verified && updater.available_version.is_some() =>
        {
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
                "采用 Ed25519 数字签名校验与增量差分更新，差分不可用时自动回退完整安装包；静默检查绝不私自下载，重启安装前会先安全保存本地数据。"
            } else {
                "Updates are verified with Ed25519 signatures and prefer incremental deltas with automatic full-package fallback. Background checks never auto-download, and local state is saved cleanly before restart."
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
                (0usize, if zh { "自动" } else { "Auto" }.to_owned()),
                (
                    1usize,
                    if zh { "预览版" } else { "Beta" }.to_owned(),
                ),
                (
                    2usize,
                    if zh { "稳定版" } else { "Stable" }.to_owned(),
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
            .bg(move || theme.get().palette().paper_sunken)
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
                            .child(dynamic(move || {
                                crate::ui::controls::status_dot(
                                    phase_tone,
                                    8.,
                                    None,
                                    theme.get().palette(),
                                )
                            }))
                            .child(
                                text(format!("v{target_version} · {stage_text}"))
                                    .text_size(px(FONT_SIZE_BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme.get().palette().graphite_base),
                            )
                            .child(neutral_badge(theme, verify_badge_text.to_owned()))
                            .child(neutral_badge(theme, transfer_mode_text.to_owned()))
                            .when_some(graduation_badge, |row, label| {
                                row.child(
                                    view()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(move || theme.get().palette().state_success_soft)
                                        .child(
                                            text(label)
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || {
                                                    theme.get().palette().state_success
                                                }),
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
                                .bg(move || theme.get().palette().slider_track)
                                .overflow_hidden()
                                .child(
                                    view()
                                        .w(relative(fill_ratio))
                                        .h(px(6.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(move || {
                                            let pal = theme.get().palette();
                                            if updater_ready {
                                                pal.state_success
                                            } else {
                                                pal.slider_fill
                                            }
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
                                    .text_color(move || theme.get().palette().graphite_soft),
                                )
                                .when_some(sha_short.clone(), |r, digest| {
                                    r.child(
                                        text(digest)
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(move || {
                                                theme.get().palette().graphite_soft
                                            }),
                                    )
                                }),
                        ),
                )
            })
            .when_some(updater.error.clone(), |box_v, err_msg| {
                box_v.child(
                    text(err_msg)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(move || theme.get().palette().state_danger),
                )
            })
            .child(
                text(updater.release_notes.unwrap_or(updates.release_notes))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(move || theme.get().palette().graphite_soft),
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
                                .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "管理版本更新通道、数字签名校验更新与系统权限引导。"
                            } else {
                                "Manage update channels, signed updates, and system permissions."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
                        ),
                )
                .child(primary_button(
                    theme,
                    if matches!(updater.phase,UpdaterPhase::Error|UpdaterPhase::Stalled) && !(updater.signature_verified && updater.available_version.is_some()){if zh{"重新检查"}else{"Check again"}}else if zh { "检查更新" } else { "Check for updates" },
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
                    Some(if zh { "桌面端应用" } else { "Desktop app" }.to_owned()),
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
                    match channel_sig.get_untracked(){1=>if zh{"预览版"}else{"Beta"},2=>if zh{"稳定版"}else{"Stable"},_=>if zh{"自动"}else{"Automatic"}},
                    Some(
                        if updater.graduated_to_stable {
                            if zh {
                                "正式版通道（已自动切换）"
                            } else {
                                "Stable (Graduated)"
                            }
                        } else if zh {
                            "自动通道策略"
                        } else {
                            "Auto channel policy"
                        }
                        .to_owned(),
                    ),
                )),
        )
        .child(updater_card)
        // Passive macOS Full Disk Access permission & drag-guide card
        .child(dynamic(move || {
            let fda_cb = Rc::clone(&fda_cb);
            fda_drag_guide_card(&os_permissions, theme.get(), zh, false, move |act| {
                fda_cb(act)
            })
        }))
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
                    .when_some(export_path, |row, path| {
                        row.child(
                            text(path)
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(move || theme.get().palette().graphite_base),
                        )
                    }),
            ))
            .when_some(exported_preview, |card, json_str| {
                card.child(
                    view()
                        .w_full()
                        .p(px(12.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(move || theme.get().palette().paper_sunken)
                        .child(
                            text(json_str)
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(move || theme.get().palette().graphite_base),
                        ),
                )
            }),
        )
}
