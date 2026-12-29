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
            frost_switch_on_change, recessed_input, secondary_button, settings_row,
            settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        shared::mobile_pairing_panel::{
            MobilePairingCallbacks, MobilePairingDensity, mobile_pairing_panel,
        },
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
    let dispatch_for_pair = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let dispatch_enable = dispatch_for_pair.clone();
    let dispatch_refresh = dispatch_for_pair.clone();
    let dispatch_retry = dispatch_for_pair;

    // Build QR pairing card via shared ADR 155 mobile_pairing_panel (Full density)
    let pairing_card = mobile_pairing_panel(
        theme,
        zh,
        remote.clone(),
        MobilePairingDensity::Full,
        MobilePairingCallbacks {
            on_enable_and_pair: Rc::new(move || {
                if let Some(send) = &dispatch_enable {
                    (send.0)(crate::state::AppCommand::EnableRemoteAndCreatePairing);
                }
            }),
            on_create_pairing: pair_cb,
            on_refresh_pairing: Rc::new(move |id, confirm| {
                if let Some(send) = &dispatch_refresh {
                    (send.0)(crate::state::AppCommand::PairingRefresh(id, confirm));
                }
            }),
            on_retry_hydrate: Rc::new(move || {
                if let Some(send) = &dispatch_retry {
                    (send.0)(crate::state::AppCommand::HydrateWave4Domains);
                }
            }),
        },
    );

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
                .bg(move || theme.get().palette().paper_sunken)
                .child(
                    text(if zh {
                        "尚无已配对设备。"
                    } else {
                        "No paired devices yet."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(move || theme.get().palette().graphite_soft),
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
                    .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    text(if zh {
                        "原生手机扫码配对、端到端加密局域网直连与零信任中继。"
                    } else {
                        "Native mobile QR pairing, LAN direct, and zero-trust encrypted relay."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(move || theme.get().palette().graphite_soft),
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
                    .child(dynamic(move || {
                        status_dot(
                            if remote.unavailable {
                                StatusTone::Error
                            } else if remote.listening {
                                StatusTone::Success
                            } else if remote.enabled {
                                StatusTone::Warning
                            } else {
                                StatusTone::Idle
                            },
                            7.0,
                            None,
                            theme.get().palette(),
                        )
                    }))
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
                .child(dynamic(move || {
                    peer_icon(
                        PeerIconName::ShieldCheck,
                        14.0,
                        theme.get().palette().graphite_soft,
                    )
                }))
                .child(
                    text(if zh {
                        "所有移动配对请求均经本地 Peer Core 鉴权并写入可追溯审计记录。"
                    } else {
                        "All mobile pairing grants are verified locally by Peer Core with auditable receipts."
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(move || theme.get().palette().graphite_fade),
                ),
        )
}
