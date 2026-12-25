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
        let saved = dir
            .configured
            .iter()
            .find(|r| r.instance_id.as_deref() == Some(id.as_str()));
        let row = saved
            .and_then(|r| serde_json::to_value(r).ok())
            .unwrap_or_else(|| discovered(entry));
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
            && saved.is_some_and(|r| r.auth_mode.as_deref() == Some("byos"))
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
            .and_then(|row| row.binary_path.as_deref())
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
    use crate::ui::shared::inline_engine_setup::{
        EngineSetupCallbacks, SetupSurfaceContext, engine_three_step_card,
    };
    let manifest = e.acp_product_id.as_deref().unwrap_or(&e.kind).to_owned();
    let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let host = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
    let install_slot = installing.then(|| {
        view()
            .w_full()
            .child(super::catalog::install_details(theme, zh, manifest))
    });

    let save_dispatch = dispatch.clone();
    let login_host = host.clone();
    let copy_host = host;

    engine_three_step_card(
        theme,
        zh,
        SetupSurfaceContext::SettingsDetail,
        e,
        guide,
        installing,
        probing,
        revision,
        install_slot,
        EngineSetupCallbacks {
            on_probe: Rc::clone(&cbs.on_probe),
            on_install_managed: Rc::clone(&cbs.on_install_managed),
            on_save_discovered: Rc::new(move |rev, instance| {
                if let Some(send) = &save_dispatch {
                    (send.0)(crate::state::AppCommand::SaveRuntime {
                        revision: rev,
                        instance,
                    });
                }
            }),
            on_login: Rc::new(move |id, manifest_id, rev, copy| {
                if let Some(b) = &login_host {
                    b.send_worker_command(crate::state::AppCommand::LoginRuntime {
                        id,
                        manifest: manifest_id,
                        revision: rev,
                        copy,
                    });
                }
            }),
            on_copy_text: Rc::new(move |text_to_copy| {
                if let Some(b) = &copy_host {
                    crate::ui::action_feedback::copy(b.clone(), text_to_copy);
                }
            }),
            on_edit_path: Some(edit),
            on_open_diagnostics: Some(Rc::new(move || tab.set(2))),
        },
    )
}

fn discovered(e: &RuntimeDirectoryEntry) -> serde_json::Value {
    crate::ui::shared::inline_engine_setup::discovered_instance_payload(e)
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
                    crate::ui::controls::danger_button(theme, label, None, delete)
                        .test_id("runtime-delete-confirm"),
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
