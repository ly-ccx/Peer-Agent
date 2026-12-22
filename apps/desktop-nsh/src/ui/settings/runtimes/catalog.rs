use super::*;
use crate::{
    rpc::settings::InstallGuide,
    state_wave4::Installation,
    ui::{
        i18n::{Locale, UiStrings},
        runtime_fields::RuntimeFields,
    },
};
pub(super) fn progress(theme: Signal<FrostTheme>, zh: bool) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let state = computed(move || fields.and_then(|f| f.live.with(|s| s.installation.clone())));
    dynamic(move || {
        let tr = |c: &'static str, e: &'static str| if zh { c } else { e };
        let (id, tone, label) = match state.get()? {
            Installation::Running(id, _, n) => (
                id,
                StatusTone::Running,
                format!(
                    "{}{}",
                    tr("正在安装", "Installing"),
                    n.map(|v| format!(" {v}%")).unwrap_or_default()
                ),
            ),
            Installation::Installed(id, ready) => (
                id,
                if ready {
                    StatusTone::Success
                } else {
                    StatusTone::Warning
                },
                if ready {
                    tr("已安装并就绪", "Installed and ready")
                } else {
                    tr(
                        "已安装，请检查登录和配置",
                        "Installed. Check sign-in and configuration.",
                    )
                }
                .into(),
            ),
            Installation::Failed(id, code) => (
                id,
                StatusTone::Error,
                match code.as_str() {
                    "probe" => tr(
                        "已安装，探测失败，请重新检测",
                        "Installed. Check failed. Try again.",
                    ),
                    "checksum" => tr(
                        "安装文件校验失败，已停止安装",
                        "The download did not pass verification.",
                    ),
                    "tool" => tr(
                        "缺少安装工具，请按说明手动安装",
                        "Required tool missing. Follow the manual steps.",
                    ),
                    "offline" => tr(
                        "未收到安装结果，请重新探测",
                        "No installation result. Check again.",
                    ),
                    "stale" => tr(
                        "引擎目录已更新，请重新选择",
                        "The catalog changed. Choose the engine again.",
                    ),
                    "save" => tr(
                        "已安装，配置未保存，请重新探测",
                        "Installed. Settings were not saved. Check again.",
                    ),
                    _ => tr(
                        "安装失败，请检查网络或按说明手动安装",
                        "Installation failed. Check the network or install manually.",
                    ),
                }
                .into(),
            ),
        };
        let name = fields?
            .directory
            .with(|d| d.manifests.iter().find(|e| e.0 == id).map(|e| e.1.clone()))
            .unwrap_or(id);
        let p = theme.get().palette();
        Some(
            view()
                .flex_row()
                .gap(px(8.))
                .items_center()
                .child(status_dot(tone, 8., None, p))
                .child(
                    text(format!("{name} · {label}"))
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base),
                ),
        )
    })
}
impl EngineEditor {
    pub(super) fn catalog(self, dir: &RuntimeDirectoryState, cb: &RuntimesCallbacks) -> View {
        let Self {
            theme,
            zh,
            wizard_open,
            selected_id,
            custom_name,
            custom_cmd,
            editor,
            config_dir,
            args,
        } = self;
        let tr = move |c: &'static str, e: &'static str| if zh { c } else { e };
        let p = theme.get().palette();
        let draft = use_context::<super::super::session::EngineDraft>();
        let expanded = draft
            .map(|d| d.expanded)
            .unwrap_or_else(|| signal(None::<String>));
        let search = draft
            .map(|d| d.catalog_search)
            .unwrap_or_else(|| signal(String::new()));
        let fields = use_context::<RuntimeFields>();
        let running = computed(move || {
            fields.and_then(|f| {
                f.live.with(|s| match &s.installation {
                    Some(Installation::Running(id, ..)) => Some(id.clone()),
                    _ => None,
                })
            })
        });
        let catalog_tab = draft.map(|d| d.catalog_tab).unwrap_or_else(|| signal(0));
        fn existing_entry<'a>(
            entries: &'a [RuntimeDirectoryEntry],
            id: &str,
        ) -> Option<&'a RuntimeDirectoryEntry> {
            entries
                .iter()
                .filter(|e| e.acp_product_id.as_deref().unwrap_or(&e.kind) == id)
                .max_by_key(|e| e.admitted)
        }
        let unadded_count = dir
            .manifests
            .iter()
            .filter(|m| existing_entry(&dir.entries, &m.0).is_none())
            .count();
        let added_count = dir.manifests.len().saturating_sub(unadded_count);
        let catalog_tabs = segmented_control(
            theme,
            catalog_tab,
            vec![
                (
                    0usize,
                    if zh {
                        format!("未添加 ({unadded_count})")
                    } else {
                        format!("Not added ({unadded_count})")
                    },
                ),
                (
                    1usize,
                    if zh {
                        format!("已添加 ({added_count})")
                    } else {
                        format!("Added ({added_count})")
                    },
                ),
            ],
        )
        .test_id("catalog-tabs");
        let manifests = dir.manifests.clone();
        let entries = dir.entries.clone();
        let guides = dir.guides.clone();
        let revision = dir.revision;
        let on_install_managed = cb.on_install_managed.clone();
        let on_probe = cb.on_probe.clone();

        raised_section_card(theme)
            .test_id("engine-catalog")
            .w_full()
            .p(px(16.))
            .flex_col()
            .gap(px(8.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .pb(px(4.))
                    .child(
                        view()
                            .flex_1()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                text(tr("添加执行引擎", "Add an engine"))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(FONT_SIZE_TITLE))
                                    .text_color(p.graphite_base),
                            )
                            .child(
                                text(tr(
                                    "选择要接入或安装的本机执行引擎",
                                    "Connect or install a local engine",
                                ))
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                            ),
                    )
                    .child(
                        secondary_button(theme, tr("取消", "Cancel"), None, move || {
                            wizard_open.set(false)
                        })
                        .test_id("add-cancel"),
                    ),
            )
            .child(
                view()
                    .pb(px(4.))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(catalog_tabs)
                    .child(
                        view()
                            .w(px(176.))
                            .child(crate::ui::controls::recessed_input(
                                theme,
                                move || search.get(),
                                tr("搜索引擎", "Search engines"),
                                tr("搜索执行引擎", "Search engines"),
                                move |q| search.set(q.to_owned()),
                            )),
                    ),
            )
            .child(dynamic(move || {
                let query = search.get().trim().to_lowercase();
                let show_added = catalog_tab.get() == 1;
                let p = theme.get().palette();
                let mut list = view().w_full().flex_col().gap(px(4.));
                let filtered: Vec<_> = manifests
                    .iter()
                    .filter(|(id, name, _)| {
                        (name.to_lowercase().contains(&query) || id.to_lowercase().contains(&query))
                            && existing_entry(&entries, id).is_some() == show_added
                    })
                    .cloned()
                    .collect();
                if filtered.is_empty() {
                    return list.child(
                        view()
                            .w_full()
                            .py(px(20.))
                            .items_center()
                            .justify_center()
                            .child(
                                text(if !query.is_empty() {
                                    tr("没有匹配的执行引擎", "No matching engines")
                                } else if show_added {
                                    tr("尚未添加任何执行引擎", "No engines added yet")
                                } else {
                                    tr(
                                        "所有支持列表中的执行引擎都已添加",
                                        "All supported engines have been added",
                                    )
                                })
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                            ),
                    );
                }
                for (id, name, managed) in filtered {
                    let entry = existing_entry(&entries, &id);
                    let busy = running.get().as_ref() == Some(&id);
                    let guide = guides.get(&id).cloned().unwrap_or_default();
                    let (tone, status, desc) = match entry {
                        _ if busy => (
                            StatusTone::Running,
                            tr("安装中", "Installing"),
                            tr("正在下载并安装受管版本", "Installing managed runtime").into(),
                        ),
                        Some(e) if e.admitted => (
                            StatusTone::Success,
                            tr("已就绪", "Ready"),
                            [tr("已添加", "Added"), e.version_label.trim()]
                                .into_iter()
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · "),
                        ),
                        Some(e) => (
                            super::entry_tone(e),
                            if zh {
                                e.status_label.as_str()
                            } else {
                                "Setup needed"
                            },
                            tr("检查本机路径与登录状态", "Check local path and sign-in").into(),
                        ),
                        None => (
                            StatusTone::Idle,
                            tr("未安装", "Not installed"),
                            guide.description.clone().unwrap_or_else(|| {
                                if managed {
                                    tr("支持一键安装", "One-click install available")
                                } else {
                                    tr(
                                        "使用本机命令行工具接入",
                                        "Connect a local command line tool",
                                    )
                                }
                                .into()
                            }),
                        ),
                    };
                    let mut row = view()
                        .test_id(&format!("catalog-row-{id}"))
                        .w_full()
                        .px(px(8.))
                        .py(px(10.))
                        .flex_row()
                        .items_center()
                        .rounded(px(RADIUS_ROW))
                        .gap(px(10.))
                        .hover(move |s| s.bg(p.paper_hover))
                        .child(executor_brand_icon(
                            &id,
                            Some(&id),
                            26.,
                            theme.get().is_dark(),
                        ))
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap(px(5.))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(
                                            text(name.clone())
                                                .text_size(px(FONT_SIZE_BODY))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.graphite_base)
                                                .whitespace_nowrap(),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(5.))
                                                .px(px(7.))
                                                .py(px(3.))
                                                .rounded(px(RADIUS_PILL))
                                                .bg(p.control_fill)
                                                .child(status_dot(tone, 7., None, p))
                                                .child(
                                                    text(status.to_owned())
                                                        .text_size(px(FONT_SIZE_MICRO))
                                                        .text_color(p.graphite_soft),
                                                ),
                                        ),
                                )
                                .child(
                                    text(desc)
                                        .truncate()
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(p.graphite_soft),
                                ),
                        );
                    if busy {
                        row = row.child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(super::super::usage::loading_motion(
                                    view().child(crate::ui::icons::peer_icon(
                                        PeerIconName::Refresh,
                                        14.,
                                        p.graphite_soft,
                                    )),
                                    true,
                                ))
                                .child(
                                    text(tr("安装中…", "Installing…"))
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(p.graphite_base),
                                ),
                        );
                    } else if let Some(e) = entry {
                        let key = e.instance_id.clone();
                        row = row.child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    text(tr("已添加", "Added"))
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(p.graphite_soft),
                                )
                                .child(
                                    secondary_button(
                                        theme,
                                        tr("查看", "View"),
                                        None,
                                        move || {
                                            selected_id.set(key.clone());
                                            wizard_open.set(false);
                                        },
                                    )
                                    .test_id(&format!("view-{id}")),
                                ),
                        );
                    } else if managed || guide.has_install_steps() {
                        let key = id.clone();
                        let install = on_install_managed.clone();
                        row = row.child(
                            secondary_button(theme, tr("安装", "Install"), None, move || {
                                expanded.set(Some(key.clone()));
                                if managed {
                                    install(key.clone(), None, revision)
                                }
                            })
                            .test_id(&format!("install-{id}")),
                        );
                    }
                    let manifest = id.clone();
                    let action = if entry.is_some() {
                        tr("新增实例", "New instance")
                    } else {
                        tr("手动配置", "Manual setup")
                    };
                    let configure = move || {
                        custom_name.set(name.clone());
                        custom_cmd.set(String::new());
                        config_dir.set(String::new());
                        args.set(String::new());
                        editor.set(Some(serde_json::json!({
                            "manifestId": manifest,
                            "authMode": "byos",
                            "enabled": true,
                        })));
                        wizard_open.set(false);
                    };
                    row = row.child(
                        secondary_button(theme, action, None, configure)
                            .test_id(&format!("configure-{id}")),
                    );
                    let probe = on_probe.clone();
                    let target = entry
                        .map(|e| e.instance_id.clone())
                        .unwrap_or_else(|| format!("{}-default", id.replace('_', "-")));
                    list = list
                        .child(row)
                        .child(install_details(theme, zh, id.clone()))
                        .child(dynamic(move || {
                            if busy {
                                return None;
                            }
                            (expanded.get().as_ref() == Some(&id)).then(|| {
                                guide_card(theme, zh, guide.clone(), probe.clone(), target.clone())
                            })
                        }));
                }
                list
            }))
    }
}
fn guide_card(
    theme: Signal<FrostTheme>,
    zh: bool,
    guide: InstallGuide,
    probe: Rc<dyn Fn(String)>,
    target: String,
) -> View {
    let tr = move |c: &'static str, e: &'static str| if zh { c } else { e };
    let p = theme.get().palette();
    let mut card = view()
        .flex_col()
        .p(px(10.))
        .gap(px(8.))
        .rounded(px(RADIUS_ROW))
        .bg(p.paper_sunken);
    let commands = guide
        .hint
        .clone()
        .filter(|h| h.lines().count() > 1)
        .or(guide.command)
        .or(guide.hint);
    for command in commands.iter().flat_map(|s| s.lines()).filter(|s| {
        !commands.as_ref().is_some_and(|c| c.contains("Windows: "))
            || s.starts_with("Windows: ") == cfg!(windows)
    }) {
        let command = command.trim_start_matches("Windows: ").to_owned();
        let strings = UiStrings::for_locale(if zh { Locale::ZhCn } else { Locale::En });
        card = card.child(
            view()
                .flex_row()
                .gap(px(10.))
                .items_center()
                .child(
                    text(command.clone())
                        .flex_1()
                        .text_color(p.graphite_base)
                        .text_size(px(FONT_SIZE_META)),
                )
                .child(crate::ui::conversation::actions::copy_button(
                    theme,
                    strings,
                    command,
                    tr("复制安装命令", "Copy command"),
                )),
        );
    }
    let mut actions = view().flex_row().items_center().gap(px(8.));
    if let Some(url) = guide.website {
        let feedback = signal(None);
        actions = actions
            .child(secondary_button(
                theme,
                tr("官方说明", "Instructions"),
                None,
                move || {
                    let url = url.clone();
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    std::thread::spawn(move || {
                        use crate::platform::{
                            editors::LaunchCommandSpec,
                            permissions::{GuideRequest, run_guide_request},
                        };
                        let program = if cfg!(target_os = "macos") {
                            "/usr/bin/open"
                        } else if cfg!(target_os = "windows") {
                            "explorer.exe"
                        } else {
                            "xdg-open"
                        };
                        let ok = std::env::var_os("PEER_NSH_CAPTURE_DIR").is_none()
                            && run_guide_request(GuideRequest::Open(LaunchCommandSpec {
                                program: program.into(),
                                args: vec![url],
                            }))
                            .is_ok();
                        let _ = tx.send(ok);
                    });
                    let _job = spawn(async move {
                        let _ = feedback.try_set(Some(rx.await.unwrap_or(false)));
                    });
                },
            ))
            .child(dynamic(move || {
                feedback.get().map(|ok| {
                    text(if ok {
                        tr("已打开", "Opened")
                    } else {
                        tr("无法打开", "Unable to open")
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft)
                })
            }));
    }
    card.child(actions.child(secondary_button(
        theme,
        tr("安装后重新探测", "Check after installing"),
        None,
        move || probe(target.clone()),
    )))
}

pub(super) fn install_details(theme: Signal<FrostTheme>, zh: bool, id: String) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let expanded = signal(false);
    let data = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| match &s.installation {
                Some(Installation::Running(m, _, percent)) if m == &id => {
                    Some((s.install_log.clone(), *percent))
                }
                _ => None,
            })
        })
    });
    dynamic(move || {
        let (log, percent) = data.get()?;
        let p = theme.get().palette();
        let tr = |c: &'static str, e: &'static str| if zh { c } else { e };
        let phase = match log.phase.as_str() {
            "downloading" => tr("下载中", "Downloading"),
            "verifying" => tr("校验中", "Verifying"),
            "extracting" | "installing_package" => tr("安装中", "Installing"),
            "done" | "saving" => tr("保存配置", "Saving configuration"),
            "probing" => tr("探测中", "Checking"),
            _ => tr("准备中", "Preparing"),
        };
        let label = format!(
            "{}{}",
            phase,
            percent.map(|v| format!(" {v}%")).unwrap_or_default()
        );
        let shown = expanded.get();
        let mut card = view()
            .flex_col()
            .rounded(px(RADIUS_ROW))
            .bg(p.paper_sunken)
            .p(px(10.))
            .gap(px(6.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(label)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_base),
                    )
                    .child(
                        secondary_button(
                            theme,
                            if shown {
                                tr("收起日志", "Hide log")
                            } else {
                                tr("安装日志", "Show log")
                            },
                            None,
                            move || expanded.set(!shown),
                        )
                        .test_id("install-log-toggle"),
                    ),
            );
        if shown {
            if log.truncated || log.lines.len() > 6 {
                card = card.child(
                    text(tr("仅保留最近的安装日志", "Showing recent output only"))
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                );
            }
            for line in log.lines.into_iter().rev().take(6).rev() {
                card = card.child(
                    text(line)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base),
                );
            }
        }
        Some(card)
    })
}
