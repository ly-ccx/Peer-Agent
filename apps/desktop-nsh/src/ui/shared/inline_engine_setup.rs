//! Shared inline 3-step external CLI/ACP setup card + built-in Peer Core quick-connect
//! drawer, reused 1:1 by both First-Run Onboarding and `Settings -> Execution Engines`.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{
        LlmProviderRecord, OAuthSessionPhase, OAuthSessionState, RuntimeDirectoryEntry,
        oauth_flow_display_label, settings::InstallGuide,
    },
    state::{QuickProviderConnectInput, QuickProviderFeedback},
    ui::{
        controls::{
            PeerAsyncAction, PeerButtonVariant, async_button, choice_strip_on_change, ghost_button,
            neutral_badge, primary_button, raised_section_card, recessed_input, secondary_button,
            spinner,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            CURVE, CURVE_PILL, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FONT_STACK_MONO,
            FrostTheme, RADIUS_CONTROL, RADIUS_INSET, RADIUS_PILL, RADIUS_ROW,
        },
    },
};

/// Surface layout variant for shared inline engine setup components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupSurfaceContext {
    /// Embedded inside an expanded onboarding row (recessed inset container, never nested cards).
    OnboardingInline,
    /// Standalone full-width setup card inside `Settings -> Execution Engines`.
    SettingsDetail,
}

/// High-level 3-step progression for an external execution engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreeStepPhase {
    Installing,
    Probing,
    Discovered,
    NeedInstall,
    NeedLogin,
    Ready,
    Issue,
}

/// Pure derived 3-step progress snapshot for an external engine row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreeStepSummary {
    pub phase: ThreeStepPhase,
    pub done_steps: u8,
    pub current_step: Option<u8>,
}

/// Derives the 3-step micro-progress state from a `RuntimeDirectoryEntry`.
pub fn resolve_engine_three_steps(
    entry: &RuntimeDirectoryEntry,
    installing: bool,
    probing: bool,
) -> ThreeStepSummary {
    if entry.admitted {
        return ThreeStepSummary {
            phase: ThreeStepPhase::Ready,
            done_steps: 3,
            current_step: None,
        };
    }
    if installing {
        return ThreeStepSummary {
            phase: ThreeStepPhase::Installing,
            done_steps: 0,
            current_step: Some(0),
        };
    }
    if probing {
        return ThreeStepSummary {
            phase: ThreeStepPhase::Probing,
            done_steps: if entry.cli_missing { 0 } else { 1 },
            current_step: Some(if entry.cli_missing { 0 } else { 2 }),
        };
    }
    let code = entry.diagnostic.as_deref().unwrap_or_default();
    let manifest = entry.acp_product_id.as_deref().unwrap_or(&entry.kind);
    let pi_missing = manifest == "pi" && code.contains("companion");
    let bun_missing = manifest == "omp"
        && (code.contains("interpreter_bun") || code.contains("interpreter_too_old"));
    if entry.probe_state == "unconfigured" {
        ThreeStepSummary {
            phase: ThreeStepPhase::Discovered,
            done_steps: 1,
            current_step: Some(1),
        }
    } else if entry.cli_missing || pi_missing || bun_missing {
        ThreeStepSummary {
            phase: ThreeStepPhase::NeedInstall,
            done_steps: 0,
            current_step: Some(0),
        }
    } else if matches!(
        entry.probe_state.as_str(),
        "auth_required" | "awaiting_login"
    ) {
        ThreeStepSummary {
            phase: ThreeStepPhase::NeedLogin,
            done_steps: 1,
            current_step: Some(1),
        }
    } else {
        ThreeStepSummary {
            phase: ThreeStepPhase::Issue,
            done_steps: if !entry.version_label.is_empty() {
                1
            } else {
                0
            },
            current_step: Some(if !entry.version_label.is_empty() {
                1
            } else {
                0
            }),
        }
    }
}

/// Renders the compact 3-segment micro-progress indicator (`done` emerald, `current` ink,
/// `pending` neutral fill — zero blue).
pub fn step_progress_bars(
    theme: Signal<FrostTheme>,
    done_steps: u8,
    current_step: Option<u8>,
) -> View {
    let p = theme.get().palette();
    let mut row = view().flex_row().items_center().gap(px(3.0));
    for idx in 0..3u8 {
        let color = if idx < done_steps {
            p.state_success
        } else if current_step == Some(idx) {
            p.graphite_base
        } else {
            p.control_hover
        };
        row = row.child(
            view()
                .w(px(14.0))
                .h(px(3.0))
                .rounded(px(RADIUS_PILL))
                .border_curve(CURVE_PILL)
                .bg(color),
        );
    }
    row
}

/// Callbacks connecting the shared 3-step engine setup card to its host surface.
#[derive(Clone)]
pub struct EngineSetupCallbacks {
    pub on_probe: Rc<dyn Fn(String)>,
    pub on_install_managed: Rc<dyn Fn(String, Option<String>, u64)>,
    pub on_save_discovered: Rc<dyn Fn(u64, serde_json::Value)>,
    pub on_login: Rc<dyn Fn(String, String, u64, bool)>,
    pub on_copy_text: Rc<dyn Fn(String)>,
    pub on_edit_path: Option<Rc<dyn Fn()>>,
    pub on_open_diagnostics: Option<Rc<dyn Fn()>>,
}

pub fn discovered_instance_payload(e: &RuntimeDirectoryEntry) -> serde_json::Value {
    serde_json::json!({
        "instanceId": e.instance_id,
        "manifestId": e.acp_product_id.as_deref().unwrap_or(&e.kind),
        "displayName": e.display_name,
        "enabled": true,
        "authMode": "byos",
        "launchArgs": []
    })
}

pub fn engine_login_instructions(id: &str, zh: bool) -> (&'static str, &'static str) {
    let (step, scope) = match id {
        "omp" => (
            "打开 OMP 后输入 /login，选择模型服务并登录",
            "本机账号默认使用 ~/.omp/config.yml。受管安装不修改系统 PATH。",
        ),
        "pi" => (
            "打开 Pi 后输入 /login，再用 /model 选择模型",
            "主程序默认使用 ~/.pi/agent/，与本机同目录的 Pi 共享配置。",
        ),
        "opencode" => (
            "运行 opencode auth login，选择服务并完成授权",
            "配置默认位于 ~/.config/opencode/，登录由 OpenCode 管理。",
        ),
        "cursor_agent" => (
            "运行 cursor-agent login，在浏览器完成授权",
            "默认使用 ~/.cursor/cli-config.json。账号核验和会话连接分别检测。",
        ),
        "antigravity_acp" => (
            "安装主程序后运行 agy login，按提示登录 Google 账号",
            "配置通常位于 ~/.gemini/antigravity-cli/。请复查当前账号。",
        ),
        "claude_code" => (
            "运行 claude auth login，在浏览器完成授权",
            "默认使用 ~/.claude/，账号与同一配置目录共享。",
        ),
        "codex" => (
            "运行 codex login，在浏览器完成授权",
            "默认使用 ~/.codex/，登录信息由 Codex 管理。",
        ),
        "gemini_cli" => (
            "打开 Gemini 后输入 /auth，选择 Google 登录方式",
            "默认使用 ~/.gemini/settings.json，请在 Gemini 内完成配置。",
        ),
        _ => (
            "在终端按引擎提示完成配置",
            "使用当前程序的本机账号，终端变量可能不会传给 Peer。",
        ),
    };
    if zh {
        (step, scope)
    } else {
        (
            match id {
                "omp" => "Enter /login",
                "pi" => "Enter /login, then /model",
                "gemini_cli" => "Enter /auth",
                "cursor_agent" => "Run cursor-agent login",
                "opencode" => "Run opencode auth login",
                "antigravity_acp" => "Run agy login",
                "claude_code" => "Run claude auth login",
                "codex" => "Run codex login",
                _ => "Follow the CLI prompts",
            },
            "Uses the local engine account. Shell variables may differ.",
        )
    }
}

/// Shared 3-step external CLI/ACP setup card reused by both `Onboarding` and `Settings -> Runtimes`.
#[allow(clippy::too_many_arguments)]
pub fn engine_three_step_card(
    theme: Signal<FrostTheme>,
    zh: bool,
    surface: SetupSurfaceContext,
    e: &RuntimeDirectoryEntry,
    guide: InstallGuide,
    installing: bool,
    probing: bool,
    revision: u64,
    install_details_slot: Option<View>,
    cbs: EngineSetupCallbacks,
) -> View {
    let p = theme.get().palette();
    let tr = |c: &'static str, en: &'static str| if zh { c } else { en };
    let id = e.instance_id.clone();
    let manifest = e.acp_product_id.as_deref().unwrap_or(&e.kind);
    let code = e.diagnostic.as_deref().unwrap_or_default();
    let discovered_row = e.probe_state == "unconfigured";
    let pi = manifest == "pi" && code.contains("companion");
    let agy = manifest == "antigravity_acp"
        && e.status_diagnostic.as_deref() == Some("runtime_missing_companion_cli");
    let bun = manifest == "omp"
        && (code.contains("interpreter_bun") || code.contains("interpreter_too_old"));
    let repair = pi || bun || e.cli_missing;
    let (step, scope) = engine_login_instructions(manifest, zh);
    let summary = resolve_engine_three_steps(e, installing, probing);

    let (title_zh, badge) = if installing {
        ("正在安装本机执行引擎…", "安装中")
    } else if probing {
        ("正在检测本机引擎", "正在检测")
    } else if discovered_row {
        ("已在本机发现此引擎，保存后即可检测账号和模型", "待启用")
    } else if e.cli_missing {
        ("未找到本机程序，请安装或指定路径", "未安装")
    } else if pi && code.contains("missing_companion") {
        ("Pi 适配器已安装，还缺少 Pi 主程序", "缺少依赖")
    } else if pi {
        ("Pi 主程序未通过版本检测", "需修复")
    } else if bun {
        ("此版本需要 Bun 1.4.4 或更高版本", "缺少依赖")
    } else if agy {
        ("未找到 agy 主程序，请先安装官方命令行工具", "缺少依赖")
    } else if e.probe_state == "awaiting_login" {
        ("完成终端配置后，切回此处复查", "待复查")
    } else if e.probe_state == "auth_required" {
        (
            match manifest {
                "omp" => "OMP 已安装，请在终端输入 /login 绑定模型账号",
                "cursor_agent" => "Cursor 需要登录，请在浏览器完成授权",
                _ => "需要完成本机登录或配置",
            },
            "需配置",
        )
    } else if code.contains("stop_unconfirmed") {
        ("上次检测未确认程序已停止，请先核对运行状态", "待确认")
    } else if code.contains("permission_denied") {
        ("本机拒绝执行此程序，请核对文件权限", "没有权限")
    } else if code.contains("interpreter_or_command_missing") {
        ("启动时找不到解释器或依赖命令", "退出 127")
    } else if code.contains("acp_internal_error") {
        ("引擎内部服务或依赖发生异常", "会话失败")
    } else if code.contains("version_unsupported") {
        ("引擎协议或版本不兼容，请更新后重试", "需更新")
    } else if code.contains("session_new") {
        ("引擎初始化通过，但未能建立会话", "连接异常")
    } else if code.contains("initialize") {
        ("未能完成引擎协议初始化", "连接异常")
    } else if code.contains("admission") {
        ("此引擎未通过运行要求检查", "暂不可用")
    } else if code.contains("version") {
        ("未能确认引擎版本", "版本异常")
    } else if code.contains("resolve") {
        ("未能确认程序入口，请检查配置路径", "需配置")
    } else {
        ("尚未确认引擎状态", "待检测")
    };

    let title = if zh {
        format!(
            "{}{}",
            title_zh,
            if code.contains("timeout") {
                "（超时）"
            } else {
                ""
            }
        )
    } else if discovered_row {
        "Local engine found. Save to check this account.".into()
    } else if pi {
        "Pi CLI is required alongside pi-acp".into()
    } else if bun {
        "Bun 1.4.4 or later is required".into()
    } else if agy {
        "Install the agy CLI to sign in".into()
    } else {
        format!("{} · {}", e.display_name, e.probe_state.replace('_', " "))
    };

    let mut card = match surface {
        SetupSurfaceContext::SettingsDetail => raised_section_card(theme)
            .w_full()
            .p(px(16.0))
            .flex_col()
            .gap(px(10.0))
            .test_id("engine-setup"),
        SetupSurfaceContext::OnboardingInline => view()
            .w_full()
            .rounded(px(RADIUS_INSET))
            .border_curve(CURVE)
            .bg(p.paper_sunken)
            .p(px(13.0))
            .flex_col()
            .gap(px(9.0))
            .test_id(&format!("onboarding-engine-setup-{}", e.instance_id)),
    };

    // Header strip
    if surface == SetupSurfaceContext::SettingsDetail {
        card = card.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    text(title)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(
                    view()
                        .self_start()
                        .rounded(px(RADIUS_PILL))
                        .border_curve(CURVE_PILL)
                        .bg(p.state_warn_soft)
                        .px(px(9.0))
                        .py(px(4.0))
                        .child(
                            text(if zh { badge } else { "Setup" })
                                .text_color(p.state_warn)
                                .text_size(px(FONT_SIZE_MICRO)),
                        ),
                ),
        );
    } else {
        card = card.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    text(title)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(step_progress_bars(
                    theme,
                    summary.done_steps,
                    summary.current_step,
                )),
        );
    }

    if installing || probing {
        card = card.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(spinner(13.0, p.graphite_soft))
                .child(
                    text(tr(
                        "检测结果会逐项更新，你可以继续使用其他引擎。",
                        "Results update independently. Other engines remain available.",
                    ))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        );
        if installing && let Some(slot) = install_details_slot {
            card = card.child(slot);
        }
        return card;
    }

    let desc = if discovered_row {
        tr(
            "保存前不会读取本机账号。启用后，Peer 将使用当前程序检测账号与可用模型。",
            "Saving enables account and model checks for this installation.",
        )
        .to_owned()
    } else if pi {
        tr(
            "pi-acp 负责连接，实际运行需要 pi。补装后两者共用同一套受管程序，保留原账号配置。",
            "Install both pi-acp and Pi in one managed directory. Your account settings are preserved.",
        )
        .to_owned()
    } else if bun {
        tr(
            "可切换到经校验的独立程序，无需另装 Bun 或 Node。",
            "Use the verified standalone build without Bun or Node.",
        )
        .to_owned()
    } else if agy {
        tr(
            "当前适配器不能执行登录。请通过 Google Antigravity 官方安装程序添加 agy，再重新检测。",
            "Install agy from Google Antigravity and check again.",
        )
        .to_owned()
    } else if manifest == "cursor_agent" && e.account_status == "authenticated" {
        tr(
            "Cursor 已确认登录。可先重新检测连接，或在终端切换账号。",
            "Cursor confirmed sign-in. Check the session again or switch accounts in Terminal.",
        )
        .to_owned()
    } else if let Some((dir, _)) = &e.effective_config {
        format!(
            "{} · {}",
            tr(
                "与使用同一配置目录的终端共享账号",
                "Shared with terminals using this directory"
            ),
            dir
        )
    } else {
        scope.to_owned()
    };

    card = card.child(
        text(desc)
            .text_size(px(FONT_SIZE_META))
            .text_color(p.graphite_soft),
    );

    let checked = !e.version_label.is_empty() && !e.cli_missing;
    let first = if checked {
        format!(
            "{} {} · {}",
            e.display_name,
            e.version_label,
            tr("已检测到程序版本", "Version detected")
        )
    } else {
        tr("确认本机程序及版本", "Check local installation and version").into()
    };
    let next = if discovered_row {
        tr(
            "保存并启用检测，沿用这一项的配置",
            "Save and check this installation",
        )
    } else if pi {
        tr(
            "补装 @earendil-works/pi-coding-agent，随后输入 /login 和 /model",
            "Install Pi, then enter /login and /model",
        )
    } else if bun || e.cli_missing {
        tr(
            "安装受管程序，完成后按提示配置账号",
            "Install the managed program and follow its setup prompts",
        )
    } else {
        step
    };
    let last = if repair || discovered_row || agy {
        tr(
            "重新检测，确认账号和可用模型",
            "Check again to verify the account and models",
        )
    } else {
        tr(
            "完成后切回 Peer 自动复查，或点击「已完成，重新检测」",
            "Return to Peer or click Check again when finished",
        )
    };

    for (i, line) in [first, next.into(), last.into()].into_iter().enumerate() {
        let done = i == 0 && checked;
        let is_active = summary.current_step == Some(i as u8);
        let mark_bg = if done {
            p.state_success_soft
        } else if is_active && surface == SetupSurfaceContext::OnboardingInline {
            p.keycap_bg
        } else if surface == SetupSurfaceContext::OnboardingInline {
            p.paper_raised
        } else {
            p.paper_sunken
        };
        let mark = view()
            .w(px(19.0))
            .h(px(19.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_PILL))
            .border_curve(CURVE_PILL)
            .bg(mark_bg);
        let mark = if done {
            mark.child(peer_icon(PeerIconName::Check, 12.0, p.state_success))
        } else {
            mark.child(
                text((i + 1).to_string())
                    .text_color(
                        if is_active && surface == SetupSurfaceContext::OnboardingInline {
                            p.keycap_fg
                        } else {
                            p.graphite_soft
                        },
                    )
                    .font_weight(if is_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_size(px(11.0)),
            )
        };
        card = card.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .child(mark)
                .child(
                    text(line)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .text_color(if done {
                            p.graphite_soft
                        } else {
                            p.graphite_base
                        }),
                ),
        );
    }

    let mut actions = view().w_full().flex_row().flex_wrap().gap(px(7.0));
    let retry = Rc::clone(&cbs.on_probe);
    let key = id.clone();

    if discovered_row {
        let instance = discovered_instance_payload(e);
        let save_cb = Rc::clone(&cbs.on_save_discovered);
        let action = PeerAsyncAction::new();
        actions = actions.child(
            async_button(
                theme,
                PeerButtonVariant::Primary,
                action,
                tr("保存并启用检测", "Save and enable checks"),
                Some(PeerIconName::Check),
                move |_op_id| {
                    save_cb(revision, instance.clone());
                },
            )
            .test_id("enable-discovered"),
        );
    } else if repair && e.managed_install_supported {
        let install = Rc::clone(&cbs.on_install_managed);
        let mid = manifest.to_owned();
        let label = if pi {
            tr("一键补装 Pi 主程序", "Install Pi CLI")
        } else if bun {
            tr("安装 OMP 独立版", "Install standalone OMP")
        } else {
            tr("安装", "Install")
        };
        actions = actions.child(
            primary_button(theme, label, None, move || {
                install(mid.clone(), Some(id.clone()), revision)
            })
            .test_id("repair-engine"),
        );
        if pi {
            let copy_cb = Rc::clone(&cbs.on_copy_text);
            let manual = guide
                .command
                .unwrap_or_else(|| "npm install -g @earendil-works/pi-coding-agent@1.11.0".into());
            actions = actions.child(secondary_button(
                theme,
                tr("复制手动安装命令", "Copy install command"),
                Some(PeerIconName::Copy),
                move || copy_cb(manual.clone()),
            ));
        }
    } else if !agy && guide.login_hint.is_some() {
        let manifest_owned = manifest.to_owned();
        let login_open = Rc::clone(&cbs.on_login);
        let login_copy = Rc::clone(&cbs.on_login);
        let id_open = id.clone();
        let id_copy = id.clone();
        let m_open = manifest_owned.clone();
        let m_copy = manifest_owned;
        if let Some(cmd) = &e.command_preview {
            card = card.child(
                view()
                    .w_full()
                    .rounded(px(RADIUS_CONTROL))
                    .border_curve(CURVE)
                    .bg(if surface == SetupSurfaceContext::OnboardingInline {
                        p.paper_raised
                    } else {
                        p.paper_sunken
                    })
                    .px(px(11.0))
                    .py(px(8.0))
                    .child(
                        text(cmd.clone())
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(11.5))
                            .text_color(p.graphite_base),
                    ),
            );
        }
        actions = actions
            .child(
                primary_button(
                    theme,
                    if surface == SetupSurfaceContext::OnboardingInline {
                        tr("开始授权登录", "Start sign-in")
                    } else {
                        tr("在终端打开并配置", "Open in Terminal")
                    },
                    None,
                    move || login_open(id_open.clone(), m_open.clone(), revision, false),
                )
                .test_id("setup-open"),
            )
            .child(
                secondary_button(
                    theme,
                    tr("复制完整命令", "Copy command"),
                    Some(PeerIconName::Copy),
                    move || login_copy(id_copy.clone(), m_copy.clone(), revision, true),
                )
                .test_id("setup-copy"),
            );
    }

    if !discovered_row {
        actions = actions.child(
            secondary_button(
                theme,
                tr("已完成，重新检测", "Check again"),
                Some(PeerIconName::Refresh),
                move || retry(key.clone()),
            )
            .test_id("setup-check"),
        );
    }

    card = card.child(actions);

    if surface == SetupSurfaceContext::SettingsDetail
        && !(e.command_preview.is_some() || discovered_row || pi || agy)
    {
        let mut extra = view().flex_row().gap(px(10.0));
        if let Some(edit_cb) = cbs.on_edit_path {
            extra = extra.child(secondary_button(
                theme,
                tr("配置引擎路径", "Configure path"),
                None,
                move || edit_cb(),
            ));
        }
        if let Some(diag_cb) = cbs.on_open_diagnostics {
            extra = extra.child(secondary_button(
                theme,
                tr("查看探测诊断", "Diagnostics"),
                None,
                move || diag_cb(),
            ));
        }
        card = card.child(extra);
    }

    card
}

/// Quick-connect provider channel presets for built-in Peer Core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickChannelKind {
    DeepSeek,
    OpenAI,
    Anthropic,
    ZhipuGlm,
    MiniMax,
    OpenRouter,
    LocalOllama,
    SubscriptionOAuth,
}

impl QuickChannelKind {
    pub fn defaults(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        match self {
            Self::DeepSeek => (
                "deepseek-api",
                "deepseek",
                "DeepSeek",
                "https://api.deepseek.com/anthropic",
                "deepseek-chat",
            ),
            Self::OpenAI => (
                "openai-api",
                "openai",
                "OpenAI",
                "https://api.openai.com/v1",
                "gpt-4o",
            ),
            Self::Anthropic => (
                "anthropic-api",
                "anthropic",
                "Anthropic",
                "https://api.anthropic.com",
                "claude-sonnet-4-20250514",
            ),
            Self::ZhipuGlm => (
                "glm-coding-plan-cn",
                "glm-coding-plan-cn",
                "智谱 GLM",
                "https://open.bigmodel.cn/api/anthropic",
                "glm-4.7",
            ),
            Self::MiniMax => (
                "minimax-cn",
                "minimax-cn",
                "MiniMax",
                "https://api.minimaxi.com/anthropic",
                "MiniMax-M3",
            ),
            Self::OpenRouter => (
                "openrouter-api",
                "openrouter",
                "OpenRouter",
                "https://openrouter.ai/api/v1",
                "anthropic/claude-sonnet-4",
            ),
            Self::LocalOllama => (
                "ollama-local",
                "ollama",
                "本机 Ollama",
                "http://127.0.0.1:11434/v1",
                "llama3.2",
            ),
            Self::SubscriptionOAuth => ("openai-chatgpt", "openai", "ChatGPT", "", ""),
        }
    }
}

/// Callbacks for the shared built-in Peer Core quick-connect drawer.
#[derive(Clone)]
pub struct PeerCoreConnectCallbacks {
    pub on_connect: Rc<dyn Fn(QuickProviderConnectInput)>,
    pub on_probe_ollama: Rc<dyn Fn()>,
    pub on_start_oauth: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_open_providers_settings: Option<Rc<dyn Fn()>>,
}

/// Inline built-in Peer Core quick-connect drawer (API Key / Local Ollama / ChatGPT & Grok OAuth).
#[allow(clippy::too_many_arguments)]
pub fn peer_core_quick_connect_drawer(
    theme: Signal<FrostTheme>,
    zh: bool,
    surface: SetupSurfaceContext,
    providers: Vec<LlmProviderRecord>,
    oauth_session: Option<OAuthSessionState>,
    local_ollama: Option<peer_contract::responses::LocalOllamaProbe>,
    local_ollama_probing: bool,
    feedback: Option<QuickProviderFeedback>,
    cbs: PeerCoreConnectCallbacks,
) -> View {
    let default_kind = if local_ollama
        .as_ref()
        .is_some_and(|p| p.reachable && p.models.as_deref().is_some_and(|m| !m.is_empty()))
    {
        QuickChannelKind::LocalOllama
    } else {
        QuickChannelKind::DeepSeek
    };
    let selected = signal(default_kind);
    let api_key = signal(String::new());
    let custom_base_url = signal(String::new());
    let custom_model = signal(String::new());
    let show_advanced = signal(false);
    let ollama_model_idx = signal(0usize);

    let tr = move |c: &'static str, e: &'static str| if zh { c } else { e };

    let channel_options = vec![
        (QuickChannelKind::DeepSeek, "DeepSeek".to_owned()),
        (QuickChannelKind::OpenAI, "OpenAI".to_owned()),
        (QuickChannelKind::Anthropic, "Anthropic".to_owned()),
        (
            QuickChannelKind::ZhipuGlm,
            tr("智谱 GLM", "Zhipu GLM").to_owned(),
        ),
        (QuickChannelKind::MiniMax, "MiniMax".to_owned()),
        (QuickChannelKind::OpenRouter, "OpenRouter".to_owned()),
        (
            QuickChannelKind::LocalOllama,
            tr("本机 Ollama", "Local Ollama").to_owned(),
        ),
        (
            QuickChannelKind::SubscriptionOAuth,
            tr("ChatGPT / Grok 订阅", "ChatGPT / Grok").to_owned(),
        ),
    ];

    let probe_ollama_on_pick = Rc::clone(&cbs.on_probe_ollama);
    let strip = choice_strip_on_change(
        theme,
        selected,
        channel_options,
        Rc::new(move |next| {
            custom_base_url.set(String::new());
            custom_model.set(String::new());
            show_advanced.set(false);
            if next == QuickChannelKind::LocalOllama {
                probe_ollama_on_pick();
            }
        }),
    )
    .flex_wrap();

    let providers_for_oauth = providers;
    let body = dynamic(move || {
        let p = theme.get().palette();
        let kind = selected.get();
        let (tpl_id, ch_id, display_name, default_url, default_model) = kind.defaults();

        match kind {
            QuickChannelKind::LocalOllama => {
                let mut col = view().w_full().flex_col().gap(px(9.0));
                if local_ollama_probing {
                    col = col.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(spinner(13.0, p.graphite_soft))
                            .child(
                                text(tr(
                                    "正在探测本机 Ollama 服务（127.0.0.1:11434）…",
                                    "Probing local Ollama (127.0.0.1:11434)…",
                                ))
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                            ),
                    );
                } else if let Some(ref probe) = local_ollama
                    && probe.reachable
                    && let Some(ref models) = probe.models
                    && !models.is_empty()
                {
                    let picked_idx = ollama_model_idx.get().min(models.len().saturating_sub(1));
                    let picked_model = models[picked_idx].id.clone();
                    col = col.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(peer_icon(PeerIconName::Check, 13.0, p.state_success))
                            .child(
                                text(if zh {
                                    format!(
                                        "已探测到本机 Ollama（127.0.0.1:11434 · {}），免密钥直连",
                                        picked_model
                                    )
                                } else {
                                    format!(
                                        "Local Ollama detected (127.0.0.1:11434 · {}), no API key needed",
                                        picked_model
                                    )
                                })
                                .flex_1()
                                .min_w_0()
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_base),
                            ),
                    );
                    if models.len() > 1 {
                        let model_opts: Vec<(usize, String)> = models
                            .iter()
                            .take(6)
                            .enumerate()
                            .map(|(idx, m)| {
                                (
                                    idx,
                                    if m.label.is_empty() {
                                        m.id.clone()
                                    } else {
                                        m.label.clone()
                                    },
                                )
                            })
                            .collect();
                        col = col.child(
                            choice_strip_on_change(
                                theme,
                                ollama_model_idx,
                                model_opts,
                                Rc::new(|_| {}),
                            )
                            .flex_wrap(),
                        );
                    }
                    let connect_cb = Rc::clone(&cbs.on_connect);
                    let probe_cb = Rc::clone(&cbs.on_probe_ollama);
                    let base_url = format!("{}/v1", probe.endpoint.trim_end_matches('/'));
                    let action = PeerAsyncAction::new();
                    col = col.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                async_button(
                                    theme,
                                    PeerButtonVariant::Primary,
                                    action,
                                    tr("直接启用本机 Ollama", "Enable local Ollama"),
                                    Some(PeerIconName::Check),
                                    move |_| {
                                        connect_cb(QuickProviderConnectInput {
                                            service_template_id: "ollama-local".into(),
                                            channel_id: "ollama".into(),
                                            name: if zh {
                                                "本机 Ollama".into()
                                            } else {
                                                "Local Ollama".into()
                                            },
                                            base_url: base_url.clone(),
                                            model: picked_model.clone(),
                                            api_key: String::new(),
                                        });
                                    },
                                )
                                .test_id("onboarding-ollama-enable"),
                            )
                            .child(secondary_button(
                                theme,
                                tr("重新探测", "Re-probe"),
                                Some(PeerIconName::Refresh),
                                move || probe_cb(),
                            )),
                    );
                } else {
                    let probe_cb = Rc::clone(&cbs.on_probe_ollama);
                    col = col
                        .child(
                            text(tr(
                                "未检测到运行中的本机 Ollama（127.0.0.1:11434）。启动 Ollama 并拉取至少一个对话模型后即可免密直连。",
                                "No local Ollama detected on 127.0.0.1:11434. Start Ollama with a chat model to connect without an API key.",
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(secondary_button(
                                    theme,
                                    tr("重新探测", "Probe again"),
                                    Some(PeerIconName::Refresh),
                                    move || probe_cb(),
                                ))
                                .child(ghost_button(
                                    theme,
                                    tr("获取 Ollama", "Get Ollama"),
                                    Some(PeerIconName::ExternalLink),
                                    move || {
                                        drop(nsh_core::element::open_url("https://ollama.com"));
                                    },
                                )),
                        );
                }
                col
            }
            QuickChannelKind::SubscriptionOAuth => {
                let mut col = view().w_full().flex_col().gap(px(9.0));
                if let Some(sess) = oauth_session.as_ref().filter(|s| s.domain == "llm") {
                    let flow_label = oauth_flow_display_label(&sess.flow, zh);
                    let phase_text = match sess.status {
                        OAuthSessionPhase::AwaitingAuthorization => {
                            tr("等待浏览器完成授权", "Awaiting browser sign-in")
                        }
                        OAuthSessionPhase::SubmittingCode => tr("提交授权中…", "Submitting…"),
                        OAuthSessionPhase::Confirming => {
                            tr("正在确认登录结果…", "Checking sign-in…")
                        }
                        OAuthSessionPhase::CheckRequired => tr("登录结果待核对", "Check sign-in"),
                        OAuthSessionPhase::Completed => {
                            if providers_for_oauth.iter().any(|p| {
                                sess.for_channel(p)
                                    && p.oauth_status.as_deref() == Some("connected")
                            }) {
                                tr("登录成功", "Signed in")
                            } else {
                                tr("登录结果待核对", "Check sign-in")
                            }
                        }
                        OAuthSessionPhase::Cancelled => tr("已取消", "Cancelled"),
                        OAuthSessionPhase::Failed => tr("授权失败", "Sign-in failed"),
                    };
                    let auth_url = sess.authorization_url.clone();
                    let sid = sess.session_id.clone();
                    let cancel_cb = Rc::clone(&cbs.on_cancel_oauth);
                    col = col
                        .child(
                            view()
                                .w_full()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    text(flow_label)
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.graphite_base),
                                )
                                .child(neutral_badge(theme, phase_text)),
                        )
                        .when(
                            sess.status == OAuthSessionPhase::AwaitingAuthorization,
                            |c| {
                                c.when_some(sess.user_code.clone(), |c, code| {
                                    c.child(
                                        view()
                                            .w_full()
                                            .px(px(10.0))
                                            .py(px(8.0))
                                            .rounded(px(RADIUS_ROW))
                                            .border_curve(CURVE)
                                            .bg(p.paper_raised)
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                text(tr("设备授权码", "Device code"))
                                                    .text_size(px(FONT_SIZE_META))
                                                    .text_color(p.graphite_soft),
                                            )
                                            .child(
                                                text(code)
                                                    .text_size(px(FONT_SIZE_TITLE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.graphite_base),
                                            ),
                                    )
                                })
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(primary_button(
                                            theme,
                                            tr("在浏览器中继续登录", "Continue in browser"),
                                            Some(PeerIconName::ExternalLink),
                                            move || {
                                                if reqwest::Url::parse(&auth_url).is_ok_and(|u| {
                                                    u.scheme() == "https" && u.host_str().is_some()
                                                }) {
                                                    drop(nsh_core::element::open_url(
                                                        auth_url.clone(),
                                                    ));
                                                }
                                            },
                                        ))
                                        .child(secondary_button(
                                            theme,
                                            tr("取消授权", "Cancel"),
                                            Some(PeerIconName::Close),
                                            move || cancel_cb(Some(sid.clone())),
                                        )),
                                )
                            },
                        );
                } else {
                    let existing_chatgpt = providers_for_oauth
                        .iter()
                        .find(|pr| pr.auth_method == "oauth_chatgpt")
                        .map(|pr| pr.id.clone())
                        .unwrap_or_else(|| "oauth_chatgpt".into());
                    let existing_grok = providers_for_oauth
                        .iter()
                        .find(|pr| pr.auth_method == "oauth_grok")
                        .map(|pr| pr.id.clone())
                        .unwrap_or_else(|| "oauth_grok".into());
                    let start_chatgpt = Rc::clone(&cbs.on_start_oauth);
                    let start_grok = Rc::clone(&cbs.on_start_oauth);
                    col = col
                        .child(
                            text(tr(
                                "使用已有的 ChatGPT 或 Grok 订阅账号直接在浏览器授权登录，令牌仅加密保存于本机钥匙串。",
                                "Sign in with your ChatGPT or Grok subscription in the browser. Tokens stay encrypted on this device.",
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .child(primary_button(
                                    theme,
                                    tr("登录 ChatGPT 订阅", "Sign in with ChatGPT"),
                                    Some(PeerIconName::Lock),
                                    move || {
                                        start_chatgpt(
                                            existing_chatgpt.clone(),
                                            "oauth_chatgpt".into(),
                                        );
                                    },
                                ))
                                .child(secondary_button(
                                    theme,
                                    tr("登录 Grok 订阅", "Sign in with Grok"),
                                    Some(PeerIconName::Lock),
                                    move || {
                                        start_grok(existing_grok.clone(), "oauth_grok".into());
                                    },
                                )),
                        );
                }
                col
            }
            _ => {
                let connect_cb = Rc::clone(&cbs.on_connect);
                let action = PeerAsyncAction::new();
                let placeholder = if zh {
                    format!("输入 {display_name} API Key（仅加密存于本机钥匙串）…")
                } else {
                    format!("Enter {display_name} API key (stored in local keychain)…")
                };
                let summary_line = if zh {
                    format!("默认端点：{default_url} · 默认模型：{default_model}")
                } else {
                    format!("Endpoint: {default_url} · Model: {default_model}")
                };

                let mut col = view()
                    .w_full()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                text(summary_line)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_soft),
                            )
                            .child(ghost_button(
                                theme,
                                if show_advanced.get() {
                                    tr("收起高级", "Hide advanced")
                                } else {
                                    tr("高级", "Advanced")
                                },
                                None,
                                move || show_advanced.update(|v| *v = !*v),
                            )),
                    )
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(view().flex_1().min_w_0().child(recessed_input(
                                theme,
                                move || api_key.get(),
                                placeholder,
                                "API Key",
                                move |v| api_key.set(v.to_owned()),
                            )))
                            .child(
                                async_button(
                                    theme,
                                    PeerButtonVariant::Primary,
                                    action,
                                    tr("验证并启用", "Verify & enable"),
                                    Some(PeerIconName::Check),
                                    move |_| {
                                        let key_trimmed = api_key.get_untracked().trim().to_owned();
                                        let url_val = custom_base_url.get_untracked();
                                        let url_trimmed = url_val.trim();
                                        let model_val = custom_model.get_untracked();
                                        let model_trimmed = model_val.trim();
                                        connect_cb(QuickProviderConnectInput {
                                            service_template_id: tpl_id.into(),
                                            channel_id: ch_id.into(),
                                            name: display_name.into(),
                                            base_url: if url_trimmed.is_empty() {
                                                default_url.into()
                                            } else {
                                                url_trimmed.into()
                                            },
                                            model: if model_trimmed.is_empty() {
                                                default_model.into()
                                            } else {
                                                model_trimmed.into()
                                            },
                                            api_key: key_trimmed,
                                        });
                                    },
                                )
                                .test_id("onboarding-peercore-verify"),
                            ),
                    );

                if show_advanced.get() {
                    col = col.child(
                        view()
                            .w_full()
                            .flex_row()
                            .gap(px(8.0))
                            .child(view().flex_1().min_w_0().child(recessed_input(
                                theme,
                                move || custom_base_url.get(),
                                default_url,
                                "Base URL",
                                move |v| custom_base_url.set(v.to_owned()),
                            )))
                            .child(view().w(px(190.0)).child(recessed_input(
                                theme,
                                move || custom_model.get(),
                                default_model,
                                "Model ID",
                                move |v| custom_model.set(v.to_owned()),
                            ))),
                    );
                }

                col
            }
        }
    });

    let p_init = theme.get().palette();
    let mut container = match surface {
        SetupSurfaceContext::OnboardingInline => view()
            .w_full()
            .rounded(px(RADIUS_INSET))
            .border_curve(CURVE)
            .bg(p_init.paper_sunken)
            .p(px(13.0))
            .flex_col()
            .gap(px(10.0))
            .test_id("onboarding-peercore-drawer"),
        SetupSurfaceContext::SettingsDetail => raised_section_card(theme)
            .w_full()
            .p(px(16.0))
            .flex_col()
            .gap(px(10.0))
            .test_id("settings-peercore-drawer"),
    };

    container = container.child(strip).child(body);

    if let Some(fb) = feedback {
        let fb_color = if fb.pending {
            p_init.graphite_soft
        } else if fb.ok {
            p_init.state_success
        } else {
            p_init.state_danger
        };
        container = container.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .when(fb.pending, |v| v.child(spinner(12.0, p_init.graphite_soft)))
                .when(!fb.pending && fb.ok, |v| {
                    v.child(peer_icon(PeerIconName::Check, 13.0, p_init.state_success))
                })
                .when(!fb.pending && !fb.ok, |v| {
                    v.child(peer_icon(PeerIconName::Warning, 13.0, p_init.state_danger))
                })
                .child(
                    text(fb.message)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(FONT_SIZE_META))
                        .text_color(fb_color),
                ),
        );
    }

    if let Some(open_prov) = cbs.on_open_providers_settings {
        container = container.child(view().w_full().flex_row().justify_end().child(ghost_button(
            theme,
            tr("更多模型渠道与高级设置", "More provider settings"),
            Some(PeerIconName::ChevronRight),
            move || open_prov(),
        )));
    }

    container
}
