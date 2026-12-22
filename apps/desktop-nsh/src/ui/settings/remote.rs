//! Settings Center `remote` panel (ADR 155 Native Mobile QR Pairing & Zero-Trust Relay):
//! - Strictly OFF by default with ZERO listening sockets until explicitly toggled ON;
//! - Pure-Rust local vector QR code generation (`crate::ui::qr::QrMatrix` — zero external
//!   services!) + bold 6-digit security fingerprint verification;
//! - LAN direct discovery & encrypted relay URL configuration (wired to Guarded Navigation);
//! - Paired mobile devices roster with one-click instant revocation.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::RemoteAccessState,
    ui::{
        controls::{
            frost_switch_on_change, primary_button, recessed_input, secondary_button, settings_row,
            settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        qr::{QrMatrix, qr_code_view},
        theme::{
            FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_ROW, StatusTone,
        },
    },
};

/// Callback bundle for ADR 155 Mobile Remote Access (`remote`) settings.
#[derive(Clone)]
pub struct RemoteAccessCallbacks {
    pub on_update_config: Rc<dyn Fn(bool, bool, bool, String)>,
    pub on_create_pairing: Rc<dyn Fn()>,
    pub on_revoke_device: Rc<dyn Fn(String)>,
}

/// Renders the ADR 155 Mobile Remote Access full-width settings section.
#[allow(clippy::too_many_arguments)]
pub fn remote_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    remote: RemoteAccessState,
    dirty: Signal<bool>,
    callbacks: RemoteAccessCallbacks,
) -> View {
    let p = theme.get().palette();
    if remote.unavailable {
        let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
        return settings_section_card(
            theme,
            if zh {
                "本地远程服务未就绪"
            } else {
                "Remote access unavailable"
            },
            Some(
                if zh {
                    "请确认本地后台服务正在运行，然后重试。"
                } else {
                    "Check that the local service is running and try again."
                }
                .into(),
            ),
        )
        .child(secondary_button(
            theme,
            if zh { "重试" } else { "Retry" },
            None,
            move || {
                if let Some(send) = &dispatch {
                    (send.0)(crate::state::AppCommand::HydrateWave4Domains);
                }
            },
        ));
    }
    let enabled_sig = signal(remote.enabled);
    let lan_sig = signal(remote.lan_discovery_enabled);
    let relay_sig = use_context::<super::session::OtherDraft>()
        .map(|d| d.relay_enabled)
        .unwrap_or_else(|| signal(remote.relay_enabled));
    let relay_url_sig = use_context::<super::session::OtherDraft>()
        .map(|d| d.relay)
        .unwrap_or_else(|| signal(remote.relay_url.clone()));
    if dirty.get_untracked()
        && remote.relay_enabled == relay_sig.get_untracked()
        && (!remote.relay_enabled || remote.relay_url == relay_url_sig.get_untracked().trim())
    {
        dirty.set(false);
    }
    if !dirty.get_untracked() {
        relay_sig.set(remote.relay_enabled);
        relay_url_sig.set(remote.relay_url.clone());
    }

    let cfg_toggle_cb = Rc::clone(&callbacks.on_update_config);
    let cfg_lan_cb = Rc::clone(&callbacks.on_update_config);

    let cfg_save_url_cb = Rc::clone(&callbacks.on_update_config);
    let pair_cb = Rc::clone(&callbacks.on_create_pairing);

    // Build QR pairing card when enabled
    let pairing_card = if remote.enabled {
        let mut card = settings_section_card(
            theme,
            if zh {
                "手机扫码配对"
            } else {
                "Native Mobile QR Pairing (Local Vector QR)"
            },
            Some(
                if zh {
                    "请使用手机扫码，并在两端核对 6 位安全指纹。"
                } else {
                    "QR matrix is synthesized offline in pure Rust with zero third-party services. Verify the 6-digit fingerprint on both devices."
                }
                .to_owned(),
            ),
        );

        if let Some(ref pair) = remote.active_pairing {
            if remote.expires.is_some()
                && let Some(dispatch) = use_context::<crate::ui::shell_wave4::SettingsDispatch>()
            {
                let id = pair.pairing_id.clone();
                let mounted = Rc::new(std::cell::Cell::new(true));
                let stop = mounted.clone();
                cleanup(move || stop.set(false));
                spawn(async move {
                    while mounted.get() {
                        nsh_core::element::timer(std::time::Duration::from_millis(1200)).await;
                        if !mounted.get() {
                            break;
                        }
                        (dispatch.0)(crate::state::AppCommand::PairingRefresh(id.clone(), None));
                    }
                });
            }
            let qr_block = match QrMatrix::encode(&pair.uri) {
                Ok(mat) => qr_code_view(theme, &mat, ((mat.size + 8) as f32 * 2. + 16.).max(168.)),
                Err(_) => view()
                    .p(px(12.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(p.paper_sunken)
                    .child(
                        text(if zh {
                            "配对信息过长，请减少直连地址后重试。"
                        } else {
                            "Too many endpoints for a QR code. Reduce the list and retry."
                        })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.state_danger),
                    ),
            };
            card = card.child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(20.0))
                    .child(qr_block)
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                view()
                                    .p(px(12.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(p.paper_sunken)
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        text(if zh {
                                            "6 位安全核对指纹"
                                        } else {
                                            "6-Digit Security Fingerprint"
                                        })
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                    )
                                    .child(
                                        text(if pair.fingerprint_6digit.is_empty() {
                                            if zh {
                                                "等待扫码"
                                            } else {
                                                "Waiting for scan"
                                            }
                                            .to_owned()
                                        } else {
                                            pair.fingerprint_6digit.clone()
                                        })
                                        .text_size(px(FONT_SIZE_DISPLAY))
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
                                if zh {
                                    "重新生成二维码"
                                } else {
                                    "Regenerate QR"
                                },
                                Some(PeerIconName::Refresh),
                                move || pair_cb(),
                            )),
                    ),
            );
            if let Some(cid) = remote.confirmation.clone()
                && !pair.fingerprint_6digit.is_empty()
                && let Some(dispatch) = use_context::<crate::ui::shell_wave4::SettingsDispatch>()
            {
                let id = pair.pairing_id.clone();
                let fp = pair.fingerprint_6digit.clone();
                let sent = signal(false);
                let decide = move |approve| {
                    let (id, cid, fp, send) =
                        (id.clone(), cid.clone(), fp.clone(), dispatch.0.clone());
                    move || {
                        if !sent.get_untracked() {
                            sent.set(true);
                            send(crate::state::AppCommand::PairingRefresh(
                                id.clone(),
                                Some((cid.clone(), fp.clone(), approve)),
                            ));
                        }
                    }
                };
                card=card.child(text(if zh{"请核对手机与本机的指纹。设备名称将在配对完成后显示。"}else{"Check that the phone and host fingerprints match. The device name appears after pairing."}).text_size(px(FONT_SIZE_META)).text_color(p.graphite_base))
                    .child(view().flex_row().gap(px(8.)).child(primary_button(theme,if zh{"确认配对"}else{"Confirm pairing"},None,decide(true))).child(secondary_button(theme,if zh{"拒绝"}else{"Reject"},None,decide(false))));
            }
        } else {
            card = card.child(settings_row(
                theme,
                if zh {
                    "生成新的配对二维码"
                } else {
                    "Create pairing QR"
                },
                Some(
                    if zh {
                        "每次配对生成一次性短期令牌与 6 位安全指纹"
                    } else {
                        "Generates a one-time short-lived token and 6-digit fingerprint"
                    }
                    .to_owned(),
                ),
                primary_button(
                    theme,
                    if zh {
                        "生成配对二维码"
                    } else {
                        "Generate QR"
                    },
                    Some(PeerIconName::QrCode),
                    move || pair_cb(),
                ),
            ));
        }
        card
    } else {
        settings_section_card(
            theme,
            if zh {
                "当前已关闭 · 零端口监听"
            } else {
                "Disabled · Zero Listening Ports"
            },
            Some(
                if zh {
                    "按最小暴露原则，远程访问默认关闭且不绑定任何本机网络端口。开启后才按需建立配对会话。"
                } else {
                    "By default, remote access is OFF with zero bound local sockets until explicitly enabled."
                }
                .to_owned(),
            ),
        )
    };

    // Paired devices card
    let mut devices_card = settings_section_card(
        theme,
        if zh {
            "已配对移动设备"
        } else {
            "Paired Mobile Devices"
        },
        Some(
            if zh {
                "吊销后立刻切断该设备的端到端加密通道与会话凭据。"
            } else {
                "Revoking immediately invalidates the device's E2E session credentials."
            }
            .to_owned(),
        ),
    );
    if remote.devices.is_empty() {
        devices_card = devices_card.child(
            view()
                .w_full()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .child(
                    text(if zh {
                        "尚无已配对设备。"
                    } else {
                        "No paired devices yet."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        );
    } else {
        for dev in &remote.devices {
            let did = dev.device_id.clone();
            let rev_cb = Rc::clone(&callbacks.on_revoke_device);
            devices_card = devices_card.child(settings_row(
                theme,
                format!("{} ({})", dev.name, dev.platform),
                Some(format!("{} · 最近活跃：{}", dev.transport, dev.last_seen)),
                secondary_button(
                    theme,
                    if zh { "吊销设备" } else { "Revoke" },
                    Some(PeerIconName::Trash),
                    move || rev_cb(did.clone()),
                ),
            ));
        }
    }

    view()
        .w_full()
        .flex_col()
        .gap(px(22.0))
        .child(
            view()
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(if zh {
                        "移动端远程访问"
                    } else {
                        "Mobile Remote Access"
                    })
                    .text_size(px(FONT_SIZE_DISPLAY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(
                    text(if zh {
                        "原生手机扫码配对、端到端加密局域网直连与零信任中继。"
                    } else {
                        "Native mobile QR pairing, LAN direct, and zero-trust encrypted relay."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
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
                    if zh { "服务状态" } else { "Service state" },
                    if remote.enabled {
                        if zh { "已开启" } else { "Enabled" }
                    } else if zh {
                        "已关闭 · 零监听"
                    } else {
                        "Off · Zero listening"
                    },
                    remote.status_message.clone(),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh { "本机" } else { "Host ID" },
                    if remote.host_id.is_empty() {
                        if zh{"未连接"}else{"Disconnected"}.to_owned()
                    } else {
                        if zh{"已连接"}else{"Connected"}.to_owned()
                    },
                    Some(if zh{format!("中继就绪 {} · 待清理 {}",remote.routes_ready,remote.cleanup_pending)}else{format!("Relay ready {} · cleanup pending {}",remote.routes_ready,remote.cleanup_pending)}),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh { "已配对设备" } else { "Paired devices" },
                    format!("{}", remote.devices.len()),
                    Some(if remote.listening {
                        if zh { "通道就绪" } else { "Listening" }.to_owned()
                    } else if zh {
                        "零监听端口".to_owned()
                    } else {
                        "Zero ports open".to_owned()
                    }),
                )),
        )
        // Master toggle & transport switches card
        .child(
            settings_section_card(
                theme,
                if zh { "远程开关与传输方式" } else { "Remote Switch & Transports" },
                None,
            )
            .child(settings_row(
                theme,
                if zh { "启用移动端远程访问" } else { "Enable mobile remote access" },
                Some(
                    if zh {
                        "关闭时立即停止全部监听与中继连接"
                    } else {
                        "Disabling stops all listeners and relay tunnels immediately"
                    }
                    .to_owned(),
                ),
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(status_dot(
                        if remote.unavailable{StatusTone::Error}else if remote.listening {
                            StatusTone::Success
                        }else if remote.enabled{StatusTone::Warning
                        } else {
                            StatusTone::Idle
                        },
                        7.0,
                        None,
                        p,
                    ))
                    .child(frost_switch_on_change(
                        theme,
                        enabled_sig,
                        if zh { "开启远程" } else { "Enable" },
                        Rc::new(move |next| {
                            cfg_toggle_cb(
                                next,
                                lan_sig.get_untracked(),
                                relay_sig.get_untracked(),
                                relay_url_sig.get_untracked(),
                            );
                        }),
                    )),
            ))
            .child(settings_row(
                theme,
                if zh { "局域网直连 (LAN)" } else { "LAN direct connection" },
                Some(
                    if zh {
                        "同 Wi-Fi 下低延迟直连，不经过任何外部中继节点"
                    } else {
                        "Low-latency direct connection over local Wi-Fi"
                    }
                    .to_owned(),
                ),
                frost_switch_on_change(
                    theme,
                    lan_sig,
                    if zh { "允许" } else { "Allow" },
                    Rc::new(move |next_lan| {
                        cfg_lan_cb(
                            enabled_sig.get_untracked(),
                            next_lan,
                            relay_sig.get_untracked(),
                            relay_url_sig.get_untracked(),
                        );
                    }),
                ),
            ))
            .child(settings_row(
                theme,
                if zh { "端到端密文中继" } else { "Encrypted relay" },
                Some(
                    if zh {
                        "外出切换蜂窝网络时仅转发密文帧，中继节点零明文可见"
                    } else {
                        "Forwards E2E encrypted frames only when away from LAN"
                    }
                    .to_owned(),
                ),
                frost_switch_on_change(
                    theme,
                    relay_sig,
                    if zh { "启用" } else { "Enable" },
                    Rc::new(move |next_relay| {
                        relay_sig.set(next_relay);
                        dirty.set(true);
                    }),
                ),
            ))
            .child(settings_row(
                theme,
                if zh { "中继服务器地址" } else { "Relay endpoint URL" },
                None,
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(view().w(px(260.0)).child(recessed_input(
                        theme,
                        move || relay_url_sig.get(),
                        "wss://example.com/relay",
                        "relay-url",
                        move |v| {
                            relay_url_sig.set(v.to_owned());
                            dirty.set(true);
                        },
                    )))
                    .child(secondary_button(
                        theme,
                        if zh { "保存中继" } else { "Save relay" },
                        Some(PeerIconName::Wifi),
                        move || {
                            cfg_save_url_cb(
                                enabled_sig.get_untracked(),
                                lan_sig.get_untracked(),
                                relay_sig.get_untracked(),
                                relay_url_sig.get_untracked(),
                            );
                        },
                    )),
            )),
        )
        .child(pairing_card)
        .child(devices_card)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(peer_icon(PeerIconName::ShieldCheck, 14.0, p.graphite_soft))
                .child(
                    text(if zh {
                        "所有移动配对请求均经本地 Peer Core 鉴权并写入可追溯审计记录。"
                    } else {
                        "All mobile pairing grants are verified locally by Peer Core with auditable receipts."
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_fade),
                ),
        )
}
