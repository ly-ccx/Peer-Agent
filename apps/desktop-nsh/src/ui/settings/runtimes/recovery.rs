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
        let (installing,probing)=use_context::<RuntimeFields>().map(|f|f.live.with(|s|{
            let installing=matches!(&s.installation,Some(Installation::Running(m,target,_)) if m==manifest && target.as_ref().is_none_or(|t|t==&id));
            (installing,s.probing_instance.as_ref()==Some(&id))
        })).unwrap_or_default();
        let saved = dir.configured.iter().find(|r| r["instanceId"] == id);
        let row=saved.cloned().unwrap_or_else(||serde_json::json!({"manifestId":manifest,"displayName":entry.display_name,"enabled":true,"authMode":"byos"}));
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
            if entry.admitted {
                menu.push(OverflowMenuAction {
                    key: "edit".into(),
                    label: tr("编辑配置", "Edit configuration").into(),
                    icon: None,
                    danger: false,
                    on_select: edit.clone(),
                });
            }
            {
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
            && saved.is_some()
            && let Some(b) = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
        {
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
    let code = e.diagnostic.as_deref().unwrap_or("");
    let auth = e.probe_state == "auth_required";
    let busy = installing || probing;
    let title = if installing {
        tr("正在安装本机执行引擎…", "Installing the local engine…")
    } else if probing {
        tr("正在检查本机引擎…", "Checking the local engine…")
    } else if auth {
        tr("需要完成本机登录或配置", "Sign in or finish local setup")
    } else {
        tr("探测未通过，请排查本机环境", "Check the local engine setup")
    };
    let reason = if busy {
        tr(
            "检查完成后将自动更新状态和模型列表。",
            "Status and models will update after the check.",
        )
    } else if e.cli_missing {
        tr(
            "未找到可执行文件，请安装引擎或检查路径。",
            "Executable missing. Install the engine or check its path.",
        )
    } else if auth {
        tr(
            "引擎未确认当前账号。请在引擎中登录，确认账号有权使用模型后重新探测。",
            "The engine could not verify this account. Sign in there and check model access, then probe again.",
        )
    } else if code.contains("timeout") {
        tr(
            "探测超时。请检查网络连接和引擎响应，再重新探测。",
            "Probe timed out. Check connectivity and the engine, then retry.",
        )
    } else if code.contains("spawn") || code.contains("path") {
        tr(
            "无法启动引擎，请检查文件路径与执行权限。",
            "Unable to launch. Check the executable path and permissions.",
        )
    } else if code.contains("version") {
        tr(
            "无法确认兼容版本，请更新本机引擎后重新探测。",
            "Version unverified. Update the local engine and retry.",
        )
    } else if code.contains("acp") || code.contains("handshake") {
        tr(
            "协议连接未完成，请检查适配器版本与本机配置。",
            "Handshake incomplete. Check the adapter version and configuration.",
        )
    } else {
        tr(
            "尚未取得可用的执行能力。请检查引擎路径、登录状态和模型权限。",
            "No usable capabilities confirmed. Check the path, sign-in and model access.",
        )
    };
    let mut card = raised_section_card(theme)
        .w_full()
        .p(px(16.))
        .flex_col()
        .gap(px(10.))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(status_dot(
                    if busy {
                        StatusTone::Running
                    } else {
                        StatusTone::Warning
                    },
                    7.,
                    None,
                    p,
                ))
                .child(
                    text(title)
                        .text_size(px(FONT_SIZE_BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            text(reason)
                .text_size(px(FONT_SIZE_BODY))
                .text_color(p.graphite_soft),
        );
    if busy {
        return card.child(super::catalog::install_details(
            theme,
            zh,
            e.acp_product_id.clone().unwrap_or_else(|| e.kind.clone()),
        ));
    }
    if auth
        && use_context::<RuntimeFields>().is_some_and(|f| {
            f.directory.with_untracked(|d| {
                d.configured
                    .iter()
                    .any(|r| r["instanceId"] == e.instance_id)
            })
        })
        && let Some(b) = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
    {
        let id = e.instance_id.clone();
        let manifest = e.acp_product_id.clone().unwrap_or_else(|| e.kind.clone());
        let probe = cbs.on_probe.clone();
        let retry = id.clone();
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
        if let Some(path) = &e.binary_path {
            card = card.child(
                text(path.clone())
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_base),
            );
            if path.replace('\\', "/").contains("/runtimes/managed/") {
                card = card.child(
                    text(tr(
                        "应用内隔离安装，不修改系统 PATH",
                        "Isolated installation. System PATH is unchanged.",
                    ))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                );
            }
        }
        if let Some((path, source)) = &e.effective_config {
            let label = match (zh, source.as_str()) {
                (true, "instance") => "实例目录",
                (true, "environment") => "环境变量",
                (true, _) => "本机默认目录",
                (false, s) => s,
            };
            let suffix = if e.kind == "claude_code" {
                tr(
                    "仅与设置相同 CLAUDE_CONFIG_DIR 的终端共享",
                    "Shared only with a terminal using the same CLAUDE_CONFIG_DIR",
                )
            } else {
                tr(
                    "与同目录的终端共享",
                    "Shared with the same terminal configuration",
                )
            };
            card = card.child(
                text(format!("{label} · {path} · {suffix}"))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            );
        }
        if e.catalog_unverified {
            card = card.child(
                text(tr(
                    "引擎已报出模型目录，完成登录后即可使用",
                    "The engine reported a model catalog. Sign in to use it.",
                ))
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
            );
        }
        card = card.child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.))
                .child(primary_button(
                    theme,
                    tr("在终端打开登录", "Sign in via Terminal"),
                    None,
                    action(false),
                ))
                .child(secondary_button(
                    theme,
                    tr("复制登录命令", "Copy sign-in command"),
                    Some(PeerIconName::Copy),
                    action(true),
                ))
                .child(secondary_button(
                    theme,
                    tr("登录后重新检测", "Check after signing in"),
                    None,
                    move || probe(retry.clone()),
                )),
        );
    }
    if !auth && guide.login_hint.is_some() {
        let name = &e.display_name;
        let exe = guide.executable.as_deref().unwrap_or(name);
        card=card.child(view().rounded(px(9.)).p(px(12.)).bg(p.paper_sunken).child(text(if zh{
            format!("在 {name} 的原生设置中管理凭据或环境变量。确认 {exe} 使用同一账号，密钥无需填入 Peer。")
        }else{format!("Manage credentials and environment variables in {name}. Confirm {exe} uses that account. Keep keys out of Peer.")}).text_size(px(FONT_SIZE_META)).text_color(p.graphite_soft)));
    }
    let id = e.instance_id.clone();
    let mut actions = view().flex_row().flex_wrap().gap(px(8.));
    if e.cli_missing && e.managed_install_supported {
        let install = cbs.on_install_managed.clone();
        let manifest = e.acp_product_id.clone().unwrap_or_else(|| e.kind.clone());
        let target = id.clone();
        actions = actions.child(secondary_button(
            theme,
            tr("安装", "Install"),
            None,
            move || install(manifest.clone(), Some(target.clone()), revision),
        ));
    }
    card.child(
        actions
            .child(secondary_button(
                theme,
                tr("配置引擎路径", "Configure engine path"),
                None,
                move || edit(),
            ))
            .child(secondary_button(
                theme,
                tr("查看探测诊断", "View diagnostics"),
                None,
                move || tab.set(2),
            )),
    )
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
