//! Single-page centered native First-Run & Quick-Setup Onboarding surface (Item #758).
//!
//! Faithfully implements the Peer Native OS design specification:
//! - Centered `max_w(680pt)` scrollable native canvas with traffic-light clearance
//!   and top-right "先看看主界面" / "返回" exit.
//! - Hero header with authentic Peer global silver cat (`BotAvatarSpec::global_peer()`),
//!   live readiness headline (`准备就绪 · 已有 N 个大脑可用` / `欢迎来到 Peer`),
//!   `一键配置推荐项`, and `进入 Peer`.
//! - Section 1 (`执行大脑`): Dual-flywheel spotlight 4 rows (`Claude Code`, `Codex`,
//!   `Antigravity / Gemini CLI`, `Peer Core`) + shared 3-step inline setup accordion +
//!   collapsible more engines + ACP directory jump.
//! - Section 2 (`常用项目`): Explicit click-only `workspace.discover_local_projects` +
//!   distinct-coat cat preview + batch Bot hatching + `syncRuntimeQuotas` neutral checkbox.
//! - Section 3 (`手机协同`): Default-collapsed `peer_collapse_with_header` wrapping
//!   shared `mobile_pairing_panel(Compact)` (zero ports / zero polling while collapsed).

#![forbid(unsafe_code)]

pub mod projects_section;

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::RuntimeDirectoryEntry,
    state::{
        OnboardingProjectDraft, QuickProviderConnectInput, RuntimeSnapshot,
        onboarding_gate::{is_peer_core_ready, ready_brain_count},
    },
    ui::{
        cat_avatar::{BotAvatarSpec, welcome_cat},
        controls::{
            ghost_button, neutral_badge, peer_collapse_with_header, peer_pressable,
            peer_state_morph, primary_button, raised_section_card, secondary_button, spinner,
        },
        i18n::Locale,
        icons::{PeerIconName, executor_brand_icon, peer_icon},
        onboarding::projects_section::{
            OnboardingCandidateRow, ProjectsSectionCallbacks, onboarding_projects_section,
        },
        shared::{
            inline_engine_setup::{
                EngineSetupCallbacks, PeerCoreConnectCallbacks, SetupSurfaceContext,
                engine_three_step_card, peer_core_quick_connect_drawer, resolve_engine_three_steps,
                step_progress_bars,
            },
            mobile_pairing_panel::{
                MobilePairingCallbacks, MobilePairingDensity, mobile_pairing_panel,
            },
        },
        theme::{
            CURVE, CURVE_PILL, FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FrostTheme,
            RADIUS_CHIP, RADIUS_INSET, RADIUS_PILL, RADIUS_ROW, TITLE_BAR_HEIGHT,
            TRAFFIC_LIGHTS_CLEARANCE,
        },
    },
};

/// Callback bundle connecting the First-Run Onboarding canvas to `shell.rs` & `RuntimeBridge`.
#[derive(Clone)]
pub struct OnboardingViewCallbacks {
    pub on_complete: Rc<dyn Fn()>,
    pub on_skip_or_back: Rc<dyn Fn()>,
    pub on_probe_instance: Rc<dyn Fn(String)>,
    pub on_install_managed: Rc<dyn Fn(String, Option<String>, u64)>,
    pub on_save_discovered: Rc<dyn Fn(u64, serde_json::Value)>,
    pub on_login_runtime: Rc<dyn Fn(String, String, u64, bool)>,
    pub on_copy_text: Rc<dyn Fn(String)>,
    pub on_connect_peer_core: Rc<dyn Fn(QuickProviderConnectInput)>,
    pub on_probe_ollama: Rc<dyn Fn()>,
    pub on_start_oauth: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_open_runtimes_settings: Rc<dyn Fn()>,
    pub on_open_providers_settings: Rc<dyn Fn()>,
    pub on_discover_projects: Rc<dyn Fn()>,
    pub on_batch_create_bots: Rc<dyn Fn(Vec<OnboardingProjectDraft>)>,
    pub on_toggle_sync_quotas: Rc<dyn Fn(bool)>,
    pub on_enable_remote_and_pair: Rc<dyn Fn()>,
    pub on_create_pairing: Rc<dyn Fn()>,
    pub on_refresh_pairing: crate::ui::shared::mobile_pairing_panel::PairingRefreshCallback,
    pub on_retry_hydrate: Rc<dyn Fn()>,
    pub on_notice: Rc<dyn Fn(String)>,
}

const SPOTLIGHT_KEYS: &[&str] = &["claude_code", "codex", "antigravity_acp", "peer"];

fn matches_spotlight(entry: &RuntimeDirectoryEntry, slot: &str) -> bool {
    let key = entry.acp_product_id.as_deref().unwrap_or(&entry.kind);
    match slot {
        "claude_code" => key == "claude_code" || entry.kind == "claude_code",
        "codex" => key == "codex" || entry.kind == "codex",
        "antigravity_acp" => {
            matches!(key, "antigravity_acp" | "gemini_cli")
                || matches!(entry.kind.as_str(), "antigravity_acp" | "gemini_cli")
        }
        "peer" => entry.is_builtin || key == "peer",
        _ => false,
    }
}

fn spotlight_meta(slot: &str, zh: bool) -> (&'static str, &'static str, &'static str) {
    match slot {
        "claude_code" => (
            "Claude Code",
            if zh { "CLI 引擎" } else { "CLI Engine" },
            if zh { "未配置" } else { "Not configured" },
        ),
        "codex" => (
            "Codex",
            if zh { "CLI 引擎" } else { "CLI Engine" },
            if zh { "未配置" } else { "Not configured" },
        ),
        "antigravity_acp" => (
            "Antigravity / Gemini CLI",
            if zh { "ACP 引擎" } else { "ACP Engine" },
            if zh { "未配置" } else { "Not configured" },
        ),
        _ => (
            "Peer Core",
            if zh { "内置免安装" } else { "Built-in" },
            if zh {
                "填入任意 API Key 或连接本机 Ollama 即刻开箱"
            } else {
                "Add any API key or local Ollama to start immediately"
            },
        ),
    }
}

fn synthetic_placeholder_entry(slot: &str, zh: bool) -> RuntimeDirectoryEntry {
    let (name, _tag, _) = spotlight_meta(slot, zh);
    RuntimeDirectoryEntry {
        instance_id: slot.to_owned(),
        kind: slot.to_owned(),
        acp_product_id: (slot != "peer").then(|| slot.to_owned()),
        display_name: name.to_owned(),
        is_builtin: slot == "peer",
        cli_missing: slot != "peer",
        probe_state: "missing".to_owned(),
        status_label: if zh { "未安装" } else { "Not installed" }.to_owned(),
        managed_install_supported: matches!(slot, "claude_code" | "codex" | "antigravity_acp"),
        ..RuntimeDirectoryEntry::default()
    }
}

fn section_card(
    theme: Signal<FrostTheme>,
    label_text: &'static str,
    body: View,
    test_id_str: &'static str,
) -> View {
    let p = theme.get().palette();
    raised_section_card(theme)
        .test_id(test_id_str)
        .w_full()
        .px(px(20.0))
        .py(px(18.0))
        .flex_row()
        .items_start()
        .gap(px(16.0))
        .child(
            view().w(px(88.0)).flex_shrink_0().pt(px(5.0)).child(
                text(label_text)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_soft),
            ),
        )
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap(px(6.0))
                .child(body),
        )
}

/// Renders the full-window centered First-Run & Quick-Setup Onboarding experience.
pub fn onboarding_view(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    cbs: OnboardingViewCallbacks,
) -> View {
    let initial = snapshot.get_untracked();
    let initial_expanded = if ready_brain_count(&initial) == 0 {
        Some("peer".to_owned())
    } else {
        initial
            .runtime_directory
            .entries
            .iter()
            .find(|e| !e.is_builtin && !e.admitted)
            .map(|e| e.instance_id.clone())
    };
    let expanded_id = signal(initial_expanded);
    let more_open = signal(false);
    let phone_open = signal(false);
    let manual_project_rows = signal(Vec::<OnboardingCandidateRow>::new());
    let unchecked_paths = signal(HashSet::<String>::new());
    let custom_avatars = signal(HashMap::<String, BotAvatarSpec>::new());

    // Auto-collapse an expanded external engine once it becomes ready.
    effect(move || {
        let cur_exp = expanded_id.get_untracked();
        if let Some(ref eid) = cur_exp {
            let now_ready = snapshot.with(|s| {
                if eid == "peer" {
                    is_peer_core_ready(s)
                } else {
                    s.runtime_directory
                        .entries
                        .iter()
                        .any(|e| e.instance_id == *eid && e.admitted)
                }
            });
            if now_ready {
                expanded_id.set(None);
            }
        }
    });

    // Trigger initial local Ollama probe once on mount when no probe has run yet.
    if initial.local_ollama.is_none() && !initial.local_ollama_probing {
        (cbs.on_probe_ollama)();
    }

    let cbs_dyn = cbs;
    view()
        .test_id("first-run-onboarding-shell")
        .w_full()
        .h_full()
        .flex_col()
        .bg(move || theme.get().palette().chrome_canvas)
        .child(dynamic(move || {
            let snap = snapshot.get();
            let p = theme.get().palette();
            let dark = theme.get().is_dark();
            let locale = Locale::from_code(&snap.locale);
            let zh = locale.is_zh();
            let tr = move |c: &'static str, e: &'static str| if zh { c } else { e };

            let ready_count = ready_brain_count(&snap);
            let peer_ready = is_peer_core_ready(&snap);
            let reentry = snap.onboarding_reentry;
            let entries = snap.runtime_directory.entries.clone();
            let guides = snap.runtime_directory.guides.clone();
            let revision = snap.runtime_directory.revision;

            // Top bar with macOS traffic-light clearance & skip/back button
            let skip_cb = Rc::clone(&cbs_dyn.on_skip_or_back);
            let topbar = view()
                .w_full()
                .h(px(TITLE_BAR_HEIGHT))
                .flex_shrink_0()
                .pl(px(TRAFFIC_LIGHTS_CLEARANCE))
                .pr(px(18.0))
                .flex_row()
                .items_center()
                .justify_end()
                .child(
                    ghost_button(
                        theme,
                        if reentry {
                            tr("返回", "Back")
                        } else {
                            tr("先看看主界面", "Explore first")
                        },
                        Some(if reentry {
                            PeerIconName::ChevronLeft
                        } else {
                            PeerIconName::ChevronRight
                        }),
                        move || skip_cb(),
                    )
                    .test_id("onboarding-skip-btn"),
                );

            // Hero header: Peer global silver cat + dynamic readiness headline + CTAs
            let hero_title = if ready_count > 0 {
                if zh {
                    format!("准备就绪 · 已有 {ready_count} 个大脑可用")
                } else {
                    format!("Ready · {ready_count} brain(s) available")
                }
            } else {
                tr("欢迎来到 Peer · 先点亮 1 个大脑", "Welcome to Peer · Connect 1 brain").into()
            };
            let hero_sub = if ready_count > 0 {
                tr(
                    "已检测到可用引擎，可按需补充其他引擎或一键带入常用项目，也可以现在直接开始。",
                    "Ready to start right away, or connect more engines and bring in your projects below.",
                )
            } else {
                tr(
                    "连接本机 CLI 引擎，或在下方内置 Peer Core 填入任意 API Key / 本机 Ollama，30 秒即可开聊。",
                    "Connect a local CLI engine or add any API key / local Ollama in built-in Peer Core below.",
                )
            };

            let complete_cb = Rc::clone(&cbs_dyn.on_complete);
            let notice_setup = Rc::clone(&cbs_dyn.on_notice);
            let entries_for_rec = entries.clone();
            let setup_all_btn = secondary_button(
                theme,
                tr("一键配置推荐项", "Quick setup"),
                None,
                move || {
                    if let Some(next_unready) = entries_for_rec
                        .iter()
                        .find(|e| !e.is_builtin && !e.admitted)
                    {
                        expanded_id.set(Some(next_unready.instance_id.clone()));
                    } else if !peer_ready {
                        expanded_id.set(Some("peer".to_owned()));
                    } else {
                        notice_setup(
                            tr(
                                "推荐执行大脑均已就绪，可直接点击「进入 Peer」开始使用。",
                                "Recommended brains are already ready. Click Enter Peer to start.",
                            )
                            .into(),
                        );
                    }
                },
            )
            .test_id("onboarding-quick-setup-btn");

            let enter_btn = primary_button(
                theme,
                if reentry {
                    tr("完成并返回", "Done")
                } else {
                    tr("进入 Peer", "Enter Peer")
                },
                Some(PeerIconName::ArrowRight),
                move || complete_cb(),
            )
            .test_id("onboarding-enter-peer-btn");

            let hero = view()
                .w_full()
                .px(px(4.0))
                .py(px(4.0))
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(14.0))
                        .min_w_0()
                        .flex_1()
                        .child(
                            view()
                                .w(px(48.0))
                                .h(px(48.0))
                                .rounded(px(RADIUS_INSET))
                                .border_curve(CURVE)
                                .overflow_hidden()
                                .flex_shrink_0()
                                .child(welcome_cat(BotAvatarSpec::global_peer(), dark, 48.0)),
                        )
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    text(hero_title)
                                        .text_size(px(FONT_SIZE_DISPLAY))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(p.graphite_base)
                                        .test_id("onboarding-hero-headline"),
                                )
                                .child(
                                    text(hero_sub)
                                        .text_size(px(12.5))
                                        .text_color(p.graphite_soft),
                                ),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .flex_shrink_0()
                        .child(setup_all_btn)
                        .child(enter_btn),
                );

            // Section 1: 执行大脑 (Spotlight 4 + More Engines + ACP Registry)
            let mut spotlight_list = view().w_full().flex_col().gap(px(6.0));
            let mut used_ids = HashSet::<String>::new();

            for &slot in SPOTLIGHT_KEYS {
                let entry_opt = entries
                    .iter()
                    .find(|e| matches_spotlight(e, slot) && !used_ids.contains(&e.instance_id));
                let entry = entry_opt
                    .cloned()
                    .unwrap_or_else(|| synthetic_placeholder_entry(slot, zh));
                used_ids.insert(entry.instance_id.clone());

                let is_peer = slot == "peer" || entry.is_builtin;
                let row_key = if is_peer {
                    "peer".to_owned()
                } else {
                    entry.instance_id.clone()
                };
                let is_ready = if is_peer { peer_ready } else { entry.admitted };
                let is_expanded = expanded_id.get().as_deref() == Some(row_key.as_str());
                let manifest = entry.acp_product_id.as_deref().unwrap_or(&entry.kind);
                let installing = matches!(
                    &snap.installation,
                    Some(crate::state_wave4::Installation::Running(m, target, _))
                        if m == manifest && target.as_ref().is_none_or(|t| t == &entry.instance_id)
                );
                let probing = snap.probing_instance.as_deref() == Some(entry.instance_id.as_str())
                    || entry.probe_state == "probing";

                let (fallback_name, tag_label, default_sub) = spotlight_meta(slot, zh);
                let display_name = if is_peer {
                    "Peer Core".to_owned()
                } else if entry.display_name.trim().is_empty() {
                    fallback_name.to_owned()
                } else {
                    entry.display_name.clone()
                };

                let detail_sub = if is_peer {
                    if peer_ready {
                        let count: usize = snap
                            .providers
                            .iter()
                            .filter(|pr| {
                                pr.api_key_configured
                                    || pr.oauth_status.as_deref() == Some("connected")
                                    || pr.channel_id == "ollama"
                            })
                            .count()
                            .max(1);
                        if zh {
                            format!("已接入 {count} 个模型渠道")
                        } else {
                            format!("{count} model provider(s) ready")
                        }
                    } else if snap.local_ollama.as_ref().is_some_and(|o| {
                        o.reachable && o.models.as_deref().is_some_and(|m| !m.is_empty())
                    }) {
                        tr(
                            "检测到本机 Ollama 可免密直连，或填入任意 API Key",
                            "Local Ollama detected (no key needed), or add any API key",
                        )
                        .to_owned()
                    } else {
                        default_sub.to_owned()
                    }
                } else if is_ready {
                    if !entry.version_label.is_empty() {
                        format!(
                            "{} · {}",
                            entry.version_label,
                            tr("本机订阅已就绪", "Ready")
                        )
                    } else {
                        tr("本机已就绪", "Ready").to_owned()
                    }
                } else if !entry.status_label.trim().is_empty() {
                    entry.status_label.clone()
                } else {
                    default_sub.to_owned()
                };

                let summary = resolve_engine_three_steps(&entry, installing, probing);
                let key_for_toggle = row_key.clone();
                let right_badge = peer_state_morph(
                    move || (is_ready, is_expanded, installing || probing),
                    if is_ready {
                        view()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(RADIUS_PILL))
                            .border_curve(CURVE_PILL)
                            .bg(p.state_success_soft)
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .child(peer_icon(PeerIconName::Check, 12.0, p.state_success))
                            .child(
                                text(tr("已就绪", "Ready"))
                                    .text_size(px(FONT_SIZE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.state_success),
                            )
                    } else if installing || probing {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(spinner(12.0, p.graphite_soft))
                            .child(
                                text(if installing {
                                    tr("安装中…", "Installing…")
                                } else {
                                    tr("检测中…", "Checking…")
                                })
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                            )
                    } else {
                        secondary_button(
                            theme,
                            if is_expanded {
                                tr("收起", "Collapse")
                            } else if is_peer {
                                tr("快速接入", "Quick connect")
                            } else {
                                tr("配置", "Configure")
                            },
                            None,
                            move || {
                                expanded_id.update(|cur| {
                                    if cur.as_deref() == Some(key_for_toggle.as_str()) {
                                        *cur = None;
                                    } else {
                                        *cur = Some(key_for_toggle.clone());
                                    }
                                });
                            },
                        )
                        .test_id(&format!("onboarding-agent-toggle-{row_key}"))
                    },
                );

                let row_header = view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_row()
                            .items_center()
                            .gap(px(11.0))
                            .child(
                                view()
                                    .w(px(30.0))
                                    .h(px(30.0))
                                    .rounded(px(RADIUS_CHIP))
                                    .border_curve(CURVE)
                                    .bg(p.control_fill)
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .child(executor_brand_icon(
                                        &entry.kind,
                                        entry.acp_product_id.as_deref(),
                                        17.0,
                                        dark,
                                    )),
                            )
                            .child(
                                view()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(7.0))
                                            .child(
                                                text(display_name)
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .text_color(p.graphite_base),
                                            )
                                            .child(neutral_badge(theme, tag_label)),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(8.0))
                                            .when(!is_peer && !is_ready, |v| {
                                                v.child(step_progress_bars(
                                                    theme,
                                                    summary.done_steps,
                                                    summary.current_step,
                                                ))
                                            })
                                            .child(
                                                text(detail_sub)
                                                    .text_size(px(FONT_SIZE_META))
                                                    .truncate()
                                                    .text_color(p.graphite_fade),
                                            ),
                                    ),
                            ),
                    )
                    .child(right_badge);

                let mut item_box = view()
                    .w_full()
                    .rounded(px(RADIUS_INSET))
                    .border_curve(CURVE)
                    .px(px(10.0))
                    .py(px(9.0))
                    .flex_col()
                    .gap(px(10.0))
                    .test_id(&format!("onboarding-agent-row-{row_key}"))
                    .child(row_header);

                if is_expanded && !is_ready {
                    let drawer = if is_peer {
                        peer_core_quick_connect_drawer(
                            theme,
                            zh,
                            SetupSurfaceContext::OnboardingInline,
                            snap.providers.clone(),
                            snap.oauth_session.clone(),
                            snap.local_ollama.clone(),
                            snap.local_ollama_probing,
                            snap.quick_provider_feedback.clone(),
                            PeerCoreConnectCallbacks {
                                on_connect: Rc::clone(&cbs_dyn.on_connect_peer_core),
                                on_probe_ollama: Rc::clone(&cbs_dyn.on_probe_ollama),
                                on_start_oauth: Rc::clone(&cbs_dyn.on_start_oauth),
                                on_cancel_oauth: Rc::clone(&cbs_dyn.on_cancel_oauth),
                                on_open_providers_settings: Some(Rc::clone(
                                    &cbs_dyn.on_open_providers_settings,
                                )),
                            },
                        )
                    } else {
                        let guide = guides.get(manifest).cloned().unwrap_or_default();
                        engine_three_step_card(
                            theme,
                            zh,
                            SetupSurfaceContext::OnboardingInline,
                            &entry,
                            guide,
                            installing,
                            probing,
                            revision,
                            None,
                            EngineSetupCallbacks {
                                on_probe: Rc::clone(&cbs_dyn.on_probe_instance),
                                on_install_managed: Rc::clone(&cbs_dyn.on_install_managed),
                                on_save_discovered: Rc::clone(&cbs_dyn.on_save_discovered),
                                on_login: Rc::clone(&cbs_dyn.on_login_runtime),
                                on_copy_text: Rc::clone(&cbs_dyn.on_copy_text),
                                on_edit_path: None,
                                on_open_diagnostics: None,
                            },
                        )
                    };
                    item_box = item_box.child(view().w_full().pl(px(41.0)).child(drawer));
                }

                spotlight_list = spotlight_list.child(item_box);
            }

            // Collapsible "More Engines" + ACP Registry link
            let extra_entries: Vec<RuntimeDirectoryEntry> = entries
                .iter()
                .filter(|e| !used_ids.contains(&e.instance_id) && !e.is_builtin)
                .cloned()
                .collect();

            let more_header = peer_pressable(
                theme,
                tr("连接更多执行引擎", "Connect more execution engines"),
                move || more_open.update(|v| *v = !*v),
            )
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(RADIUS_ROW))
            .border_curve(CURVE)
            .hover(move |s| s.bg(p.paper_sunken))
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(9.0))
                    .child(peer_icon(PeerIconName::Plus, 14.0, p.graphite_soft))
                    .child(
                        text(tr(
                            "连接更多执行引擎（OpenCode、Cursor、Copilot、Pi…）",
                            "Connect more execution engines (OpenCode, Cursor, Copilot, Pi…)",
                        ))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                    ),
            )
            .child(peer_icon(
                if more_open.get() {
                    PeerIconName::ChevronUp
                } else {
                    PeerIconName::ChevronDown
                },
                14.0,
                p.graphite_soft,
            ));

            let open_runtimes = Rc::clone(&cbs_dyn.on_open_runtimes_settings);
            let cbs_more = cbs_dyn.clone();
            let more_section = peer_collapse_with_header(
                move || more_open.get(),
                more_header,
                move || {
                    let mut wrap = view().w_full().flex_col().gap(px(6.0)).pt(px(4.0));
                    for extra in extra_entries {
                        let eid = extra.instance_id.clone();
                        let is_exp = expanded_id.get().as_deref() == Some(eid.as_str());
                        let eid_toggle = eid.clone();
                        let manifest = extra.acp_product_id.as_deref().unwrap_or(&extra.kind);
                        let guide = guides.get(manifest).cloned().unwrap_or_default();
                        let mut row_wrap = view().w_full().flex_col().gap(px(6.0)).child(
                            view()
                                .w_full()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(RADIUS_ROW))
                                .border_curve(CURVE)
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(9.0))
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            view()
                                                .w(px(24.0))
                                                .h(px(24.0))
                                                .rounded(px(RADIUS_CHIP))
                                                .border_curve(CURVE)
                                                .bg(p.control_fill)
                                                .items_center()
                                                .justify_center()
                                                .child(executor_brand_icon(
                                                    &extra.kind,
                                                    extra.acp_product_id.as_deref(),
                                                    14.0,
                                                    dark,
                                                )),
                                        )
                                        .child(
                                            text(extra.display_name.clone())
                                                .text_size(px(FONT_SIZE_BODY))
                                                .font_weight(FontWeight::MEDIUM)
                                                .truncate()
                                                .text_color(p.graphite_base),
                                        ),
                                )
                                .child(if extra.admitted {
                                    neutral_badge(theme, tr("已就绪", "Ready"))
                                } else {
                                    secondary_button(
                                        theme,
                                        if is_exp {
                                            tr("收起", "Collapse")
                                        } else {
                                            tr("配置", "Configure")
                                        },
                                        None,
                                        move || {
                                            expanded_id.update(|cur| {
                                                if cur.as_deref() == Some(eid_toggle.as_str()) {
                                                    *cur = None;
                                                } else {
                                                    *cur = Some(eid_toggle.clone());
                                                }
                                            });
                                        },
                                    )
                                }),
                        );
                        if is_exp && !extra.admitted {
                            row_wrap = row_wrap.child(
                                view().w_full().pl(px(33.0)).child(engine_three_step_card(
                                    theme,
                                    zh,
                                    SetupSurfaceContext::OnboardingInline,
                                    &extra,
                                    guide,
                                    false,
                                    extra.probe_state == "probing",
                                    revision,
                                    None,
                                    EngineSetupCallbacks {
                                        on_probe: Rc::clone(&cbs_more.on_probe_instance),
                                        on_install_managed: Rc::clone(&cbs_more.on_install_managed),
                                        on_save_discovered: Rc::clone(&cbs_more.on_save_discovered),
                                        on_login: Rc::clone(&cbs_more.on_login_runtime),
                                        on_copy_text: Rc::clone(&cbs_more.on_copy_text),
                                        on_edit_path: None,
                                        on_open_diagnostics: None,
                                    },
                                )),
                            );
                        }
                        wrap = wrap.child(row_wrap);
                    }
                    wrap.child(
                        view()
                            .w_full()
                            .px(px(10.0))
                            .pt(px(4.0))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .min_w_0()
                                    .flex_1()
                                    .child(peer_icon(PeerIconName::Blocks, 15.0, p.graphite_soft))
                                    .child(
                                        text(tr(
                                            "从 ACP 开放协议目录接入更多引擎",
                                            "Browse the open ACP engine directory",
                                        ))
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(p.graphite_soft),
                                    ),
                            )
                            .child(secondary_button(
                                theme,
                                tr("浏览目录", "Browse directory"),
                                None,
                                move || open_runtimes(),
                            )),
                    )
                },
            );

            let brains_card = section_card(
                theme,
                tr("执行大脑", "Brains"),
                view()
                    .w_full()
                    .flex_col()
                    .gap(px(4.0))
                    .child(spotlight_list)
                    .child(more_section),
                "onboarding-section-brains",
            );

            // Section 2: 常用项目
            let projects_card = section_card(
                theme,
                tr("常用项目", "Projects"),
                onboarding_projects_section(
                    theme,
                    zh,
                    snap.bots.clone(),
                    snap.discovered_projects.clone(),
                    snap.batch_bot_progress.clone(),
                    snap.settings_state.sync_runtime_quotas,
                    manual_project_rows,
                    unchecked_paths,
                    custom_avatars,
                    ProjectsSectionCallbacks {
                        on_discover: Rc::clone(&cbs_dyn.on_discover_projects),
                        on_batch_create: Rc::clone(&cbs_dyn.on_batch_create_bots),
                        on_toggle_sync_quotas: Rc::clone(&cbs_dyn.on_toggle_sync_quotas),
                        on_notice: Rc::clone(&cbs_dyn.on_notice),
                    },
                ),
                "onboarding-section-projects",
            );

            // Section 3: 手机协同 (Default collapsed -> 0 ports & 0 polling timers!)
            let paired_count = snap.remote_access.devices.len();
            let phone_header = view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_row()
                        .items_center()
                        .gap(px(11.0))
                        .child(
                            view()
                                .w(px(30.0))
                                .h(px(30.0))
                                .rounded(px(RADIUS_CHIP))
                                .border_curve(CURVE)
                                .bg(p.control_fill)
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .child(peer_icon(PeerIconName::Smartphone, 15.0, p.graphite_base)),
                        )
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(
                                            text(tr(
                                                "在手机上随时随地使用 Peer",
                                                "Use Peer anywhere from your phone",
                                            ))
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.graphite_base),
                                        )
                                        .when(paired_count > 0, |v| {
                                            v.child(neutral_badge(
                                                theme,
                                                if zh {
                                                    format!("已配对 {paired_count} 台")
                                                } else {
                                                    format!("{paired_count} paired")
                                                },
                                            ))
                                        }),
                                )
                                .child(
                                    text(tr(
                                        "端到端加密直连这台电脑，出门在外也能查看子任务进展与远程拍板。",
                                        "End-to-end encrypted link to this computer for monitoring tasks and approving decisions remotely.",
                                    ))
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_soft),
                                ),
                        ),
                )
                .child(
                    secondary_button(
                        theme,
                        if phone_open.get() {
                            tr("收起", "Collapse")
                        } else {
                            tr("展开配对", "Pair phone")
                        },
                        None,
                        move || phone_open.update(|v| *v = !*v),
                    )
                    .test_id("onboarding-phone-toggle"),
                );

            let remote_state = snap.remote_access.clone();
            let enable_remote_cb = Rc::clone(&cbs_dyn.on_enable_remote_and_pair);
            let create_pair_cb = Rc::clone(&cbs_dyn.on_create_pairing);
            let refresh_pair_cb = Rc::clone(&cbs_dyn.on_refresh_pairing);
            let retry_hydrate_cb = Rc::clone(&cbs_dyn.on_retry_hydrate);

            // Mount the polling mobile pairing panel ONLY when expanded so collapsed state has 0 timers.
            let phone_body = peer_collapse_with_header(
                move || phone_open.get(),
                phone_header,
                move || {
                    view().w_full().pt(px(10.0)).child(when(
                        move || phone_open.get(),
                        move || {
                            mobile_pairing_panel(
                                theme,
                                zh,
                                remote_state.clone(),
                                MobilePairingDensity::Compact,
                                MobilePairingCallbacks {
                                    on_enable_and_pair: Rc::clone(&enable_remote_cb),
                                    on_create_pairing: Rc::clone(&create_pair_cb),
                                    on_refresh_pairing: Rc::clone(&refresh_pair_cb),
                                    on_retry_hydrate: Rc::clone(&retry_hydrate_cb),
                                },
                            )
                            .into_element()
                        },
                    ))
                },
            );

            let phone_card = section_card(
                theme,
                tr("手机协同", "Mobile"),
                phone_body,
                "onboarding-section-phone",
            );

            // Privacy & zero-silent-escalation footnote
            let footnote = view()
                .w_full()
                .pt(px(2.0))
                .pb(px(16.0))
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .child(peer_icon(PeerIconName::ShieldCheck, 13.0, p.graphite_fade))
                .child(
                    text(tr(
                        "本机优先与零静默越权：读写受保护目录或屏幕自动化仅在任务需要时现场向你确认，随时可在「设置 / 通用」重新打开此向导。",
                        "Local-first & zero silent prompts: protected folders or automation ask only when needed. Reopen anytime in Settings / General.",
                    ))
                    .text_size(px(11.5))
                    .text_color(p.graphite_fade),
                );

            view()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex_col()
                .child(topbar)
                .child(
                    scroll().flex_1().w_full().child(
                        view()
                            .w_full()
                            .items_center()
                            .px(px(24.0))
                            .pb(px(28.0))
                            .child(
                                view()
                                    .w_full()
                                    .max_w(px(680.0))
                                    .flex_col()
                                    .gap(px(18.0))
                                    .child(hero)
                                    .child(brains_card)
                                    .child(projects_card)
                                    .child(phone_card)
                                    .child(footnote),
                            ),
                    ),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{
        RemoteAccessState, RuntimeDirectoryEntry, RuntimeDirectoryState, settings::InstallGuide,
    };
    use peer_contract::responses::{DiscoveredLocalProject, LocalOllamaModel, LocalOllamaProbe};

    #[test]
    fn r46_onboarding_dual_flywheel_and_shared_setup() {
        use std::sync::Mutex;
        static TEST_EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
        TEST_EVENTS.lock().unwrap().clear();

        #[component]
        fn OnboardingHarness() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            let mut init = RuntimeSnapshot {
                ready: true,
                locale: "zh-CN".into(),
                ..Default::default()
            };
            init.settings_state.sync_runtime_quotas = true;
            let mut guides = std::collections::BTreeMap::new();
            guides.insert(
                "claude_code".into(),
                InstallGuide {
                    login_hint: Some("claude auth login".into()),
                    ..Default::default()
                },
            );
            init.runtime_directory = RuntimeDirectoryState {
                revision: 3,
                entries: vec![
                    RuntimeDirectoryEntry {
                        instance_id: "claude-1".into(),
                        kind: "claude_code".into(),
                        acp_product_id: Some("claude_code".into()),
                        display_name: "Claude Code".into(),
                        version_label: "v2.0.14".into(),
                        probe_state: "auth_required".into(),
                        command_preview: Some("claude auth login".into()),
                        admitted: false,
                        ..Default::default()
                    },
                    RuntimeDirectoryEntry {
                        instance_id: "codex-1".into(),
                        kind: "codex".into(),
                        acp_product_id: Some("codex".into()),
                        display_name: "Codex".into(),
                        version_label: "v0.42.0".into(),
                        probe_state: "ready".into(),
                        admitted: true,
                        ..Default::default()
                    },
                ],
                guides,
                ..Default::default()
            };
            init.local_ollama = Some(LocalOllamaProbe {
                reachable: true,
                endpoint: "http://127.0.0.1:11434".into(),
                models: Some(vec![LocalOllamaModel {
                    id: "qwen3:14b".into(),
                    label: "qwen3:14b".into(),
                    size_bytes: None,
                    parameter_size: Some("14B".into()),
                }]),
                error_code: None,
            });
            init.remote_access = RemoteAccessState {
                enabled: false,
                unavailable: false,
                ..Default::default()
            };
            let snap = signal(init);

            let record = |msg: String| {
                TEST_EVENTS.lock().unwrap().push(msg);
            };
            let cbs = OnboardingViewCallbacks {
                on_complete: Rc::new(move || record("complete".into())),
                on_skip_or_back: Rc::new(move || record("skip".into())),
                on_probe_instance: Rc::new(move |id| record(format!("probe:{id}"))),
                on_install_managed: Rc::new(move |m, _, _| record(format!("install:{m}"))),
                on_save_discovered: Rc::new(move |_, _| record("save_disc".into())),
                on_login_runtime: Rc::new(move |id, _, _, copy| {
                    record(format!("login:{id}:{copy}"))
                }),
                on_copy_text: Rc::new(move |_| record("copy".into())),
                on_connect_peer_core: Rc::new(move |input| {
                    record(format!("connect:{}:{}", input.channel_id, input.model))
                }),
                on_probe_ollama: Rc::new(move || record("probe_ollama".into())),
                on_start_oauth: Rc::new(move |t, f| record(format!("oauth:{t}:{f}"))),
                on_cancel_oauth: Rc::new(move |_| record("cancel_oauth".into())),
                on_open_runtimes_settings: Rc::new(move || record("open_runtimes".into())),
                on_open_providers_settings: Rc::new(move || record("open_providers".into())),
                on_discover_projects: Rc::new(move || {
                    record("discover_projects".into());
                    snap.update(|s| {
                        s.discovered_projects.scanned = true;
                        s.discovered_projects.items = vec![
                            DiscoveredLocalProject {
                                path: "/Users/demo/Projects/alpha".into(),
                                display_path: "~/Projects/alpha".into(),
                                name: "alpha".into(),
                                is_git_repo: true,
                                sources: vec!["codex".into()],
                                last_active_ms: Some(100),
                            },
                            DiscoveredLocalProject {
                                path: "/Users/demo/Projects/beta".into(),
                                display_path: "~/Projects/beta".into(),
                                name: "beta".into(),
                                is_git_repo: true,
                                sources: vec!["git_root".into()],
                                last_active_ms: Some(90),
                            },
                        ];
                    });
                }),
                on_batch_create_bots: Rc::new(move |drafts| {
                    record(format!("batch_create:{}", drafts.len()))
                }),
                on_toggle_sync_quotas: Rc::new(move |v| record(format!("sync_quotas:{v}"))),
                on_enable_remote_and_pair: Rc::new(move || record("enable_remote_and_pair".into())),
                on_create_pairing: Rc::new(move || record("create_pairing".into())),
                on_refresh_pairing: Rc::new(move |id, _| record(format!("refresh_pair:{id}"))),
                on_retry_hydrate: Rc::new(move || record("retry_hydrate".into())),
                on_notice: Rc::new(move |m| record(format!("notice:{m}"))),
            };
            onboarding_view(theme, snap, cbs)
        }

        let root = nsh_testing::windowed_root::<OnboardingHarness>();
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport = nsh_core::geometry::Size::new(px(1100.0), px(1400.0));
        let mut app = nsh_testing::Headless::start(config).expect("start onboarding harness");
        app.first_render().expect("first render");

        let has_event = |needle: &str| TEST_EVENTS.lock().unwrap().iter().any(|e| e == needle);

        // 1. Dynamic readiness headline shows 1 ready brain (Codex).
        assert!(app.shows("准备就绪 · 已有 1 个大脑可用"));
        // 2. Discovery must NOT fire automatically before clicking!
        assert!(
            !has_event("discover_projects"),
            "project discovery must be explicit click-only"
        );
        // 3. Phone section is collapsed by default (zero enable/poll events).
        assert!(!app.shows("开启并生成配对码"));
        assert!(
            !TEST_EVENTS
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.starts_with("refresh_pair") || e == "enable_remote_and_pair")
        );

        // 4. Shared 3-step inline setup for Claude Code is expanded automatically.
        assert!(app.shows("开始授权登录"));

        // 5. Switch inline expansion to Peer Core -> Local Ollama auto-selected & clickable.
        app.press("id:onboarding-agent-toggle-peer")
            .expect("expand peer core");
        assert!(app.shows("直接启用本机 Ollama"));
        app.press("id:onboarding-ollama-enable")
            .expect("enable ollama");
        assert!(has_event("connect:ollama:qwen3:14b"));

        // 6. Click explicit project discovery button -> triggers discover_projects & renders 2 projects.
        app.press("id:onboarding-discover-projects")
            .expect("click discover");
        assert!(has_event("discover_projects"));
        app.wait_for("为已选 2 个项目生成专属机器人")
            .expect("discovered projects shown");
        app.press("id:onboarding-batch-create-bots")
            .expect("batch create");
        assert!(has_event("batch_create:2"));

        // 7. Toggle syncRuntimeQuotas neutral checkbox.
        app.press("id:onboarding-sync-quotas-checkbox")
            .expect("toggle quotas");
        assert!(has_event("sync_quotas:false"));

        // 8. Expand phone section on demand and click Enable & generate QR.
        app.press("id:onboarding-phone-toggle")
            .expect("expand phone");
        app.wait_for("开启并生成配对码")
            .expect("phone panel expanded");
        app.press("id:onboarding-phone-enable")
            .expect("enable phone");
        assert!(has_event("enable_remote_and_pair"));

        // 9. Enter Peer triggers completion.
        app.press("id:onboarding-enter-peer-btn")
            .expect("enter peer");
        assert!(has_event("complete"));
    }
}
