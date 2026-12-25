//! Shared Native Mobile QR Pairing panel reused 1:1 by `Settings -> Remote` (`Full`)
//! and First-Run Onboarding Section 3 (`Compact`).
//!
//! Security & resource invariants:
//! - Remote access remains OFF with zero listening sockets until explicitly enabled.
//! - The 1200ms confirmation poll loop starts ONLY when an active pairing session is
//!   mounted, and cancels immediately via `cleanup` on collapse or view exit (0% idle CPU).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::RemoteAccessState,
    ui::{
        controls::{
            PeerAsyncAction, PeerButtonVariant, async_button, primary_button, secondary_button,
            settings_row, settings_section_card,
        },
        icons::PeerIconName,
        qr::{QrMatrix, qr_code_view},
        theme::{
            CURVE, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_INSET, RADIUS_ROW,
        },
    },
};

/// Layout density for [`mobile_pairing_panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobilePairingDensity {
    /// Embedded compact drawer inside First-Run Onboarding (108pt QR, recessed inset surface).
    Compact,
    /// Full-width Settings Center card (`Settings -> Remote`, 168pt+ QR).
    Full,
}

/// Callback type for refreshing or confirming an active mobile pairing session.
pub type PairingRefreshCallback = Rc<dyn Fn(String, Option<(String, String, bool)>)>;

/// Callback bundle for [`mobile_pairing_panel`].
#[derive(Clone)]
pub struct MobilePairingCallbacks {
    pub on_enable_and_pair: Rc<dyn Fn()>,
    pub on_create_pairing: Rc<dyn Fn()>,
    pub on_refresh_pairing: PairingRefreshCallback,
    pub on_retry_hydrate: Rc<dyn Fn()>,
}

/// Renders the local vector QR pairing + 6-digit fingerprint + confirmation flow.
pub fn mobile_pairing_panel(
    theme: Signal<FrostTheme>,
    zh: bool,
    remote: RemoteAccessState,
    density: MobilePairingDensity,
    cbs: MobilePairingCallbacks,
) -> View {
    let p = theme.get().palette();
    let tr = |c: &'static str, e: &'static str| if zh { c } else { e };

    if remote.unavailable {
        let retry = Rc::clone(&cbs.on_retry_hydrate);
        let btn = secondary_button(theme, tr("重试", "Retry"), None, move || retry());
        return match density {
            MobilePairingDensity::Full => settings_section_card(
                theme,
                tr("本地远程服务未就绪", "Remote access unavailable"),
                Some(
                    tr(
                        "请确认本地后台服务正在运行，然后重试。",
                        "Check that the local service is running and try again.",
                    )
                    .into(),
                ),
            )
            .child(btn),
            MobilePairingDensity::Compact => view()
                .w_full()
                .rounded(px(RADIUS_INSET))
                .border_curve(CURVE)
                .bg(p.paper_sunken)
                .p(px(13.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    text(tr(
                        "本地远程服务暂未就绪，请稍后重试。",
                        "Local remote service is not ready yet.",
                    ))
                    .flex_1()
                    .min_w_0()
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                )
                .child(btn),
        };
    }

    if !remote.enabled {
        return match density {
            MobilePairingDensity::Full => settings_section_card(
                theme,
                tr("当前已关闭 · 零端口监听", "Disabled · Zero Listening Ports"),
                Some(
                    tr(
                        "按最小暴露原则，远程访问默认关闭且不绑定任何本机网络端口。开启后才按需建立配对会话。",
                        "By default, remote access is OFF with zero bound local sockets until explicitly enabled.",
                    )
                    .to_owned(),
                ),
            ),
            MobilePairingDensity::Compact => {
                let enable_cb = Rc::clone(&cbs.on_enable_and_pair);
                let action = PeerAsyncAction::new();
                view()
                    .w_full()
                    .rounded(px(RADIUS_INSET))
                    .border_curve(CURVE)
                    .bg(p.paper_sunken)
                    .p(px(14.0))
                    .flex_col()
                    .gap(px(10.0))
                    .test_id("onboarding-phone-off-panel")
                    .child(
                        text(tr(
                            "远程访问默认关闭且零端口监听。点击下方按钮开启端到端加密通道并生成一次性配对二维码。",
                            "Remote access starts OFF with zero open ports. Click below to enable encrypted access and generate a one-time pairing QR.",
                        ))
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft),
                    )
                    .child(
                        view().flex_row().items_center().child(
                            async_button(
                                theme,
                                PeerButtonVariant::Primary,
                                action,
                                tr("开启并生成配对码", "Enable & generate QR"),
                                Some(PeerIconName::QrCode),
                                move |_| enable_cb(),
                            )
                            .test_id("onboarding-phone-enable"),
                        ),
                    )
            }
        };
    }

    // Active polling ONLY when an expiring pairing session is mounted.
    if let Some(ref pair) = remote.active_pairing
        && remote.expires.is_some()
    {
        let id = pair.pairing_id.clone();
        let refresh = Rc::clone(&cbs.on_refresh_pairing);
        let mounted = Rc::new(std::cell::Cell::new(true));
        let stop = mounted.clone();
        cleanup(move || stop.set(false));
        spawn(async move {
            while mounted.get() {
                nsh_core::element::timer(std::time::Duration::from_millis(1200)).await;
                if !mounted.get() {
                    break;
                }
                refresh(id.clone(), None);
            }
        });
    }

    let pair_cb = Rc::clone(&cbs.on_create_pairing);
    let body = if let Some(ref pair) = remote.active_pairing {
        let qr_size = match density {
            MobilePairingDensity::Compact => 108.0,
            MobilePairingDensity::Full => ((pair.uri.len().min(60) as f32) + 168.0).min(210.0),
        };
        let qr_block = match QrMatrix::encode(&pair.uri) {
            Ok(mat) => {
                let side = match density {
                    MobilePairingDensity::Compact => qr_size,
                    MobilePairingDensity::Full => ((mat.size + 8) as f32 * 2.0 + 16.0).max(168.0),
                };
                qr_code_view(theme, &mat, side)
            }
            Err(_) => view()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .border_curve(CURVE)
                .bg(if density == MobilePairingDensity::Compact {
                    p.paper_raised
                } else {
                    p.paper_sunken
                })
                .child(
                    text(tr(
                        "配对信息过长，请减少直连地址后重试。",
                        "Too many endpoints for a QR code. Reduce the list and retry.",
                    ))
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.state_danger),
                ),
        };

        let fp_text = if pair.fingerprint_6digit.is_empty() {
            tr("等待扫码", "Waiting for scan").to_owned()
        } else {
            pair.fingerprint_6digit.clone()
        };

        let mut right_col = view().flex_1().min_w_0().flex_col().gap(px(8.0));
        if density == MobilePairingDensity::Compact {
            right_col = right_col
                .child(
                    text(tr(
                        "使用 Peer iOS / Android 扫码配对",
                        "Scan with Peer iOS / Android",
                    ))
                    .text_size(px(FONT_SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(
                    text(tr(
                        "端到端加密直连（盲中继不留存任何密钥或会话正文）。",
                        "End-to-end encrypted connection; relays never see keys or chat contents.",
                    ))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                );
        }

        let fp_card_bg = if density == MobilePairingDensity::Compact {
            p.paper_raised
        } else {
            p.paper_sunken
        };
        right_col = right_col
            .child(
                view()
                    .px(px(12.0))
                    .py(px(if density == MobilePairingDensity::Compact {
                        8.0
                    } else {
                        12.0
                    }))
                    .rounded(px(RADIUS_ROW))
                    .border_curve(CURVE)
                    .bg(fp_card_bg)
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        text(tr("6 位安全核对指纹", "6-Digit Security Fingerprint"))
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_soft),
                    )
                    .child(
                        text(fp_text)
                            .text_size(px(if density == MobilePairingDensity::Compact {
                                FONT_SIZE_TITLE
                            } else {
                                FONT_SIZE_DISPLAY
                            }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                    ),
            )
            .child(
                text(if zh {
                    format!("二维码有效期为 {} 秒", pair.expires_in_secs)
                } else {
                    format!("QR code valid for {}s", pair.expires_in_secs)
                })
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_fade),
            )
            .child(secondary_button(
                theme,
                if density == MobilePairingDensity::Compact {
                    tr("刷新一次性配对码", "Refresh one-time QR")
                } else {
                    tr("重新生成二维码", "Regenerate QR")
                },
                Some(PeerIconName::Refresh),
                move || pair_cb(),
            ));

        let mut stack = view().w_full().flex_col().gap(px(12.0)).child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(if density == MobilePairingDensity::Compact {
                    16.0
                } else {
                    20.0
                }))
                .child(qr_block)
                .child(right_col),
        );

        if let Some(cid) = remote.confirmation.clone()
            && !pair.fingerprint_6digit.is_empty()
        {
            let id = pair.pairing_id.clone();
            let fp = pair.fingerprint_6digit.clone();
            let sent = signal(false);
            let refresh_approve = Rc::clone(&cbs.on_refresh_pairing);
            let refresh_reject = Rc::clone(&cbs.on_refresh_pairing);
            let id_ok = id.clone();
            let cid_ok = cid.clone();
            let fp_ok = fp.clone();
            let id_no = id;
            let cid_no = cid;
            let fp_no = fp;
            stack = stack
                .child(
                    text(tr(
                        "请核对手机与本机的指纹。设备名称将在配对完成后显示。",
                        "Check that the phone and host fingerprints match. The device name appears after pairing.",
                    ))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_base),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(px(8.0))
                        .child(primary_button(
                            theme,
                            tr("确认配对", "Confirm pairing"),
                            None,
                            move || {
                                if !sent.get_untracked() {
                                    sent.set(true);
                                    refresh_approve(
                                        id_ok.clone(),
                                        Some((cid_ok.clone(), fp_ok.clone(), true)),
                                    );
                                }
                            },
                        ))
                        .child(secondary_button(
                            theme,
                            tr("拒绝", "Reject"),
                            None,
                            move || {
                                if !sent.get_untracked() {
                                    sent.set(true);
                                    refresh_reject(
                                        id_no.clone(),
                                        Some((cid_no.clone(), fp_no.clone(), false)),
                                    );
                                }
                            },
                        )),
                );
        }

        stack
    } else if density == MobilePairingDensity::Compact {
        view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                text(tr(
                    "远程访问已开启，点击生成一次性配对二维码。",
                    "Remote access is enabled. Generate a one-time pairing QR code.",
                ))
                .flex_1()
                .min_w_0()
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
            )
            .child(primary_button(
                theme,
                tr("生成配对二维码", "Generate QR"),
                Some(PeerIconName::QrCode),
                move || pair_cb(),
            ))
    } else {
        settings_row(
            theme,
            tr("生成新的配对二维码", "Create pairing QR"),
            Some(
                tr(
                    "每次配对生成一次性短期令牌与 6 位安全指纹",
                    "Generates a one-time short-lived token and 6-digit fingerprint",
                )
                .to_owned(),
            ),
            primary_button(
                theme,
                tr("生成配对二维码", "Generate QR"),
                Some(PeerIconName::QrCode),
                move || pair_cb(),
            ),
        )
    };

    match density {
        MobilePairingDensity::Full => settings_section_card(
            theme,
            tr("手机扫码配对", "Native Mobile QR Pairing (Local Vector QR)"),
            Some(
                tr(
                    "请使用手机扫码，并在两端核对 6 位安全指纹。",
                    "QR matrix is synthesized offline in pure Rust with zero third-party services. Verify the 6-digit fingerprint on both devices.",
                )
                .to_owned(),
            ),
        )
        .child(body),
        MobilePairingDensity::Compact => view()
            .w_full()
            .rounded(px(RADIUS_INSET))
            .border_curve(CURVE)
            .bg(p.paper_sunken)
            .p(px(14.0))
            .test_id("onboarding-phone-active-panel")
            .child(body),
    }
}
