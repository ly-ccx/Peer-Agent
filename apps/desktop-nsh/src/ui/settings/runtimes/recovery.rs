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
        let confirm = signal(false);
        if !entry.is_builtin && !installing && !probing {
            menu.push(OverflowMenuAction {
                key: "edit".into(),
                label: tr("编辑配置", "Edit configuration").into(),
                icon: None,
                danger: false,
                on_select: edit.clone(),
            });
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
        let confirmation = saved.is_some().then(|| {
            view().child(when(
                move || confirm.get(),
                move || {
                    let send = dispatch.clone();
                    let id = id.clone();
                    view()
                        .flex_row()
                        .gap(px(8.))
                        .child(secondary_button(
                            theme,
                            if zh { "取消" } else { "Cancel" },
                            None,
                            move || confirm.set(false),
                        ))
                        .child(secondary_button(
                            theme,
                            if zh {
                                "确认删除实例"
                            } else {
                                "Confirm deletion"
                            },
                            None,
                            move || {
                                confirm.set(false);
                                if let Some(send) = &send {
                                    (send.0)(crate::state::AppCommand::DeleteRuntime {
                                        revision,
                                        id: id.clone(),
                                    })
                                }
                            },
                        ))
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
    let auth = ["auth", "login", "account", "credential"]
        .iter()
        .any(|key| code.contains(key));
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
        return card;
    }
    if guide.login_hint.is_some() {
        let name = &e.display_name;
        let exe = guide.executable.as_deref().unwrap_or(name);
        card=card.child(view().rounded(px(9.)).p(px(12.)).bg(p.paper_sunken).child(text(if zh{
            format!("在 {name} 的原生设置中管理凭据或环境变量。确认 {exe} 使用同一账号，密钥无需填入 Peer。")
        }else{format!("Manage credentials and environment variables in {name}. Confirm {exe} uses that account. Keep keys out of Peer.")}).text_size(px(FONT_SIZE_META)).text_color(p.graphite_soft)));
    }
    let probe = cbs.on_probe.clone();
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
                tr("配置路径与环境变量", "Paths and environment"),
                None,
                move || edit(),
            ))
            .child(
                secondary_button(theme, tr("重新探测", "Probe engine"), None, move || {
                    probe(id.clone())
                })
                .test_id("probe-current"),
            )
            .child(secondary_button(
                theme,
                tr("查看探测诊断", "View diagnostics"),
                None,
                move || tab.set(2),
            )),
    )
}
