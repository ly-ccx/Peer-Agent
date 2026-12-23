//! Local sign-in stays with the CLI. Never treat a manifest hint as an executable.
use super::*;
use crate::{
    rpc::settings::InstallGuide, state_wave4::Installation, ui::runtime_fields::RuntimeFields,
};

pub(super) struct Actions {
    pub menu: Vec<OverflowMenuAction>,
    pub edit: Rc<dyn Fn()>,
    pub confirmation: Option<View>,
    pub diagnostic: String,
    pub guide: InstallGuide,
    pub installing: bool,
    pub probing: bool,
}
impl EngineEditor {
    pub(super) fn recovery(
        self,
        dir: &RuntimeDirectoryState,
        entry: &RuntimeDirectoryEntry,
        dispatch: Option<crate::ui::shell_wave4::SettingsDispatch>,
    ) -> Actions {
        let Self {
            theme,
            zh,
            custom_name,
            custom_cmd,
            config_dir,
            args,
            editor,
            ..
        } = self;
        let tr = |c: &'static str, e: &'static str| if zh { c } else { e };
        let id = entry.instance_id.clone();
        let manifest = entry.acp_product_id.as_deref().unwrap_or(&entry.kind);
        let guide = dir.guides.get(manifest).cloned().unwrap_or_default();
        let (installing,manual_probe)=use_context::<RuntimeFields>().map(|f|f.live.with(|s|{
            let installing=matches!(&s.installation,Some(Installation::Running(m,target,_)) if m==manifest && target.as_ref().is_none_or(|t|t==&id));
            (installing,s.probing_instance.as_ref()==Some(&id))
        })).unwrap_or_default();
        let probing = manual_probe || entry.probe_state == "probing";
        let saved = dir.configured.iter().find(|r| r["instanceId"] == id);
        let row = saved.cloned().unwrap_or_else(|| discovered(entry));
        let edit: Rc<dyn Fn()> = Rc::new(move || {
            custom_name.set(row["displayName"].as_str().unwrap_or_default().into());
            custom_cmd.set(row["binaryPath"].as_str().unwrap_or_default().into());
            config_dir.set(row["configDir"].as_str().unwrap_or_default().into());
            args.set(
                row["launchArgs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            editor.set(Some(row.clone()));
        });
        let diagnostic = format!(
            "{} · {}\n{}",
            manifest,
            entry.version_label,
            entry
                .diagnostic
                .as_deref()
                .unwrap_or(tr("未返回错误码", "No failure code reported"))
        );
        let mut menu = vec![];
        if let Some(b) = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>() {
            let report = diagnostic.clone();
            menu.push(OverflowMenuAction {
                key: "copy".into(),
                label: tr("复制诊断", "Copy diagnostics").into(),
                icon: Some(PeerIconName::Copy),
                danger: false,
                on_select: Rc::new(move || {
                    crate::ui::action_feedback::copy(b.clone(), report.clone())
                }),
            });
        }
        let confirm = signal(
            crate::ui::surface_effects::capture()
                && std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("r27-engine-delete")
                && entry.instance_id == "claude-example",
        );
        if !entry.is_builtin && !installing && !probing {
            if entry.admitted
                || entry.command_preview.is_some()
                || saved.is_none()
                || entry
                    .diagnostic
                    .as_deref()
                    .is_some_and(|v| v.contains("companion"))
            {
                menu.push(OverflowMenuAction {
                    key: "edit".into(),
                    label: tr("编辑配置", "Edit configuration").into(),
                    icon: None,
                    danger: false,
                    on_select: edit.clone(),
                });
            }
            if saved.is_some() {
                menu.push(OverflowMenuAction {
                    key: "delete".into(),
                    label: tr("删除实例", "Delete instance").into(),
                    icon: Some(PeerIconName::Trash),
                    danger: true,
                    on_select: Rc::new(move || confirm.set(true)),
                });
            }
        }
        let revision = dir.revision;
        if entry.admitted
            && !entry.is_builtin
            && guide.login_hint.is_some()
            && saved.is_some_and(|r| r["authMode"] == "byos")
            && let Some(b) = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        {
            let copy = b.clone();
            let copy_id = id.clone();
            let product = manifest.to_owned();
            menu.push(OverflowMenuAction {
                key: "copy-login".into(),
                label: tr("复制登录命令", "Copy sign-in command").into(),
                icon: Some(PeerIconName::Copy),
                danger: false,
                on_select: Rc::new(move || {
                    copy.send_worker_command(crate::state::AppCommand::LoginRuntime {
                        id: copy_id.clone(),
                        manifest: product.clone(),
                        revision,
                        copy: true,
                    })
                }),
            });
            let key = id.clone();
            let mid = manifest.to_owned();
            menu.push(OverflowMenuAction {
                key: "login".into(),
                label: tr("重新登录 / 切换账号", "Sign in again / Switch account").into(),
                icon: None,
                danger: false,
                on_select: Rc::new(move || {
                    b.send_worker_command(crate::state::AppCommand::LoginRuntime {
                        id: key.clone(),
                        manifest: mid.clone(),
                        revision,
                        copy: false,
                    })
                }),
            });
        }
        if entry.managed_install_supported
            && saved.is_some()
            && !installing
            && !probing
            && let Some(b) = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        {
            let key = id.clone();
            let mid = manifest.to_owned();
            menu.push(OverflowMenuAction {
                key: "reinstall".into(),
                label: tr("重新安装", "Reinstall").into(),
                icon: None,
                danger: false,
                on_select: Rc::new(move || {
                    b.send_worker_command(crate::state::AppCommand::InstallManagedRuntime {
                        instance_id: Some(key.clone()),
                        manifest_id: mid.clone(),
                        revision,
                    })
                }),
            });
        }
        let name = entry.display_name.clone();
        let managed = saved
            .and_then(|row| row["binaryPath"].as_str())
            .is_some_and(|p| {
                p.replace('\\', "/")
                    .contains(&format!("/runtimes/managed/{manifest}/"))
            });
        let confirmation = (!entry.is_builtin).then(|| {
            view().child(when(
                move || confirm.get(),
                move || {
                    let id = id.clone();
                    let send = dispatch.clone();
                    removal_card(
                        theme,
                        zh,
                        &name,
                        managed,
                        move || confirm.set(false),
                        move || {
                            confirm.set(false);
                            if let Some(send) = &send {
                                (send.0)(crate::state::AppCommand::DeleteRuntime {
                                    revision,
                                    id: id.clone(),
                                })
                            }
                        },
                    )
                },
            ))
        });
        Actions {
            menu,
            edit,
            confirmation,
            diagnostic,
            guide,
            installing,
            probing,
        }
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn guidance(
    theme: Signal<FrostTheme>,
    zh: bool,
    e: &RuntimeDirectoryEntry,
    tab: Signal<usize>,
    edit: Rc<dyn Fn()>,
    guide: InstallGuide,
    installing: bool,
    probing: bool,
    cbs: &RuntimesCallbacks,
    revision: u64,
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
    let (step, scope) = instructions(manifest, zh);
    let (title, badge) = if installing {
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
            title,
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
    let mut card = raised_section_card(theme)
        .w_full()
        .p(px(16.))
        .flex_col()
        .gap(px(10.))
        .test_id("engine-setup")
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(
                    text(title)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(
                    view()
                        .self_start()
                        .rounded(px(RADIUS_PILL))
                        .bg(p.state_warn_soft)
                        .px(px(9.))
                        .py(px(4.))
                        .child(
                            text(if zh { badge } else { "Setup" })
                                .text_color(p.state_warn)
                                .text_size(px(FONT_SIZE_MICRO)),
                        ),
                ),
        );
    if installing || probing {
        card = card.child(
            text(tr(
                "检测结果会逐项更新，你可以继续使用其他引擎。",
                "Results update independently. Other engines remain available.",
            ))
            .text_size(px(FONT_SIZE_META))
            .text_color(p.graphite_soft),
        );
        if installing {
            card = card.child(super::catalog::install_details(theme, zh, manifest.into()));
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
        tr("pi-acp 负责连接，实际运行需要 pi。补装后两者共用同一套受管程序，保留原账号配置。","Install both pi-acp and Pi in one managed directory. Your account settings are preserved.").to_owned()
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
        let mark = view()
            .w(px(19.))
            .h(px(19.))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_PILL))
            .bg(if done {
                p.state_success_soft
            } else {
                p.paper_sunken
            });
        let mark = if done {
            mark.child(crate::ui::icons::peer_icon(
                PeerIconName::Check,
                13.,
                p.state_success,
            ))
        } else {
            mark.child(
                text((i + 1).to_string())
                    .text_color(p.graphite_soft)
                    .text_size(px(11.)),
            )
        };
        card = card.child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(9.))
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
    let mut actions = view().w_full().flex_row().flex_wrap().gap(px(7.));
    let retry = cbs.on_probe.clone();
    let key = id.clone();
    let host = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
    if discovered_row {
        let instance = discovered(e);
        let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
        actions = actions.child(
            primary_button(
                theme,
                tr("保存并启用检测", "Save and enable checks"),
                Some(PeerIconName::Check),
                move || {
                    if let Some(send) = &dispatch {
                        (send.0)(crate::state::AppCommand::SaveRuntime {
                            revision,
                            instance: instance.clone(),
                        });
                    }
                },
            )
            .test_id("enable-discovered"),
        );
    } else if repair && e.managed_install_supported {
        let install = cbs.on_install_managed.clone();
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
        if pi && let Some(b) = host {
            let manual = guide
                .command
                .unwrap_or_else(|| "npm install -g @earendil-works/pi-coding-agent@1.11.0".into());
            actions = actions.child(secondary_button(
                theme,
                tr("复制手动安装命令", "Copy install command"),
                Some(PeerIconName::Copy),
                move || crate::ui::action_feedback::copy(b.clone(), manual.clone()),
            ));
        }
    } else if !agy
        && guide.login_hint.is_some()
        && let Some(b) = host
    {
        let manifest = manifest.to_owned();
        let action = move |copy| {
            let (b, id, manifest) = (b.clone(), id.clone(), manifest.clone());
            move || {
                b.send_worker_command(crate::state::AppCommand::LoginRuntime {
                    id: id.clone(),
                    manifest: manifest.clone(),
                    revision,
                    copy,
                })
            }
        };
        if let Some(cmd) = &e.command_preview {
            card = card.child(
                view()
                    .w_full()
                    .rounded(px(9.))
                    .bg(p.paper_sunken)
                    .px(px(11.))
                    .py(px(9.))
                    .child(
                        text(cmd.clone())
                            .font_family(crate::ui::theme::FONT_STACK_MONO)
                            .text_size(px(11.5))
                            .text_color(p.graphite_base),
                    ),
            );
        }
        actions = actions
            .child(
                primary_button(
                    theme,
                    tr("在终端打开并配置", "Open in Terminal"),
                    None,
                    action(false),
                )
                .test_id("setup-open"),
            )
            .child(
                secondary_button(
                    theme,
                    tr("复制完整命令", "Copy command"),
                    Some(PeerIconName::Copy),
                    action(true),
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
    if e.command_preview.is_some() || discovered_row || pi || agy {
        return card.child(actions);
    }
    card.child(actions).child(
        view()
            .flex_row()
            .gap(px(10.))
            .child(secondary_button(
                theme,
                tr("配置引擎路径", "Configure path"),
                None,
                move || edit(),
            ))
            .child(secondary_button(
                theme,
                tr("查看探测诊断", "Diagnostics"),
                None,
                move || tab.set(2),
            )),
    )
}

fn discovered(e: &RuntimeDirectoryEntry) -> serde_json::Value {
    serde_json::json!({"instanceId":e.instance_id,"manifestId":e.acp_product_id.as_deref().unwrap_or(&e.kind),"displayName":e.display_name,"enabled":true,"authMode":"byos","launchArgs":[]})
}
fn instructions(id: &str, zh: bool) -> (&'static str, &'static str) {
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

fn removal_card(
    theme: Signal<FrostTheme>,
    zh: bool,
    name: &str,
    managed: bool,
    cancel: impl Fn() + 'static,
    delete: impl Fn() + 'static,
) -> View {
    let p = theme.get().palette();
    let title = if zh {
        format!("删除 {name} 实例？")
    } else {
        format!("Delete the {name} instance?")
    };
    let detail = if managed && zh {
        "将移除实例并清理未被其他实例使用的 Peer 应用内受管程序文件，不删除你的账号登录态。"
    } else if managed {
        "Remove this instance and its unshared Peer-managed program files. Your sign-in will be kept."
    } else if zh {
        "仅移除 Peer 内的实例配置，保留本机已安装的命令行工具和登录状态。"
    } else {
        "Only the Peer instance configuration will be removed. The installed CLI and sign-in will be kept."
    };
    let label = if zh {
        "确认删除"
    } else {
        "Confirm deletion"
    };
    view()
        .test_id("runtime-delete-card")
        .w_full()
        .flex_col()
        .gap(px(8.))
        .p(px(14.))
        .rounded(px(RADIUS_ROW))
        .bg(p.state_danger_soft)
        .child(
            text(title)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(FONT_SIZE_BODY))
                .text_color(p.graphite_base),
        )
        .child(
            text(detail)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_base),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(secondary_button(
                    theme,
                    if zh { "取消" } else { "Cancel" },
                    None,
                    cancel,
                ))
                .child(
                    view()
                        .test_id("runtime-delete-confirm")
                        .h(px(32.))
                        .px(px(12.))
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_INSET))
                        .bg(p.state_danger)
                        .cursor_pointer()
                        .focus_visible(move |s| {
                            s.outline(px(2.))
                                .outline_offset(px(1.))
                                .outline_color(p.focus_ring)
                        })
                        .active(|s| s.opacity(0.8))
                        .on_press(delete)
                        .label(label)
                        .child(
                            text(label)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.paper_base),
                        ),
                ),
        )
}

#[cfg(test)]
#[test]
fn runtime_deletion_is_labeled_and_right_aligned() {
    #[component]
    fn ConfirmHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        view()
            .w(px(580.))
            .flex_col()
            .child(text("Codex"))
            .child(removal_card(theme, true, "Codex", false, || {}, || {}))
    }
    let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ConfirmHarness>());
    config.viewport = nsh_core::geometry::Size::new(px(960.), px(680.));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("删除 Codex 实例？").unwrap();
    assert!(app.shows("仅移除 Peer 内的实例配置，保留本机已安装的命令行工具和登录状态。"));
    let screen = app.screen();
    let card = screen
        .layout("id:runtime-delete-card")
        .unwrap()
        .unwrap()
        .bounds;
    let button = screen
        .layout("id:runtime-delete-confirm")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(button.origin.y.0 > card.origin.y.0 + 32.);
    assert!(button.origin.x.0 > card.origin.x.0 + card.size.width.0 / 2.);
}
