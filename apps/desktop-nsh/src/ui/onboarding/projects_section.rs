//! Section 2 of First-Run Onboarding: explicit local project discovery, distinct-coat
//! project cat avatar preview, manual `nsh v0.11.0` folder picker, batch bot hatching,
//! and the `syncRuntimeQuotas` neutral checkbox.

#![forbid(unsafe_code)]

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::BotListItem,
    state::{BatchBotCreateOutcome, OnboardingDiscoveryState, OnboardingProjectDraft},
    ui::{
        cat_avatar::{BotAvatarSpec, assign_distinct_project_avatars, welcome_cat},
        controls::{
            PeerAsyncAction, PeerButtonVariant, async_button, ghost_button,
            native_checkbox_on_change, neutral_badge, peer_pressable, secondary_button, spinner,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            CURVE, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme,
            RADIUS_CHIP, RADIUS_DETAIL, RADIUS_INSET, RADIUS_ROW,
        },
    },
};

/// Isolated folder-picker Seam powered by `nsh v0.11.0` `file_dialog().open_folder().await`.
pub async fn pick_project_folder() -> Option<PathBuf> {
    nsh_core::prelude::file_dialog()
        .open_folder()
        .await
        .ok()
        .flatten()
}

/// Local candidate item shown in the onboarding project picker list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingCandidateRow {
    pub path: String,
    pub display_path: String,
    pub name: String,
    pub source_hint: String,
    pub avatar: BotAvatarSpec,
}

/// Callback bundle for Section 2 (`常用项目`).
#[derive(Clone)]
pub struct ProjectsSectionCallbacks {
    pub on_discover: Rc<dyn Fn()>,
    pub on_batch_create: Rc<dyn Fn(Vec<OnboardingProjectDraft>)>,
    pub on_toggle_sync_quotas: Rc<dyn Fn(bool)>,
    pub on_notice: Rc<dyn Fn(String)>,
}

fn source_label(sources: &[String], is_git: bool, zh: bool) -> String {
    let mut parts = Vec::new();
    for s in sources {
        match s.as_str() {
            "codex" => parts.push(if zh {
                "Codex 最近活跃"
            } else {
                "Codex recent"
            }),
            "claude" => parts.push(if zh {
                "Claude Code 最近活跃"
            } else {
                "Claude Code recent"
            }),
            "git_root" => parts.push(if zh { "Git 仓库" } else { "Git repo" }),
            _ => {}
        }
    }
    if parts.is_empty() && is_git {
        parts.push(if zh { "Git 仓库" } else { "Git repo" });
    }
    parts.join(" · ")
}

/// Renders Section 2 (`常用项目`) inside the centered onboarding canvas.
#[allow(clippy::too_many_arguments)]
pub fn onboarding_projects_section(
    theme: Signal<FrostTheme>,
    zh: bool,
    existing_bots: Vec<BotListItem>,
    discovery: OnboardingDiscoveryState,
    batch_progress: Option<BatchBotCreateOutcome>,
    sync_runtime_quotas: bool,
    manual_rows: Signal<Vec<OnboardingCandidateRow>>,
    unchecked_paths: Signal<HashSet<String>>,
    custom_avatars: Signal<HashMap<String, BotAvatarSpec>>,
    cbs: ProjectsSectionCallbacks,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let tr = |c: &'static str, e: &'static str| if zh { c } else { e };

    let bound_paths: HashSet<String> = existing_bots
        .iter()
        .map(|b| b.path.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let created_paths: HashSet<String> = batch_progress
        .as_ref()
        .map(|b| b.created_paths.iter().cloned().collect())
        .unwrap_or_default();

    let mut rows: Vec<OnboardingCandidateRow> = manual_rows.get();
    let manual_seen: HashSet<String> = rows.iter().map(|r| r.path.clone()).collect();
    let auto_avatars = assign_distinct_project_avatars(
        &existing_bots,
        discovery.items.len().saturating_add(rows.len()),
    );
    for (idx, item) in discovery.items.iter().enumerate() {
        if manual_seen.contains(&item.path) {
            continue;
        }
        let default_spec = auto_avatars
            .get(idx + rows.len())
            .copied()
            .unwrap_or_else(BotAvatarSpec::global_peer);
        let spec = custom_avatars
            .with(|m| m.get(&item.path).copied())
            .unwrap_or(default_spec);
        rows.push(OnboardingCandidateRow {
            path: item.path.clone(),
            display_path: item.display_path.clone(),
            name: item.name.clone(),
            source_hint: source_label(&item.sources, item.is_git_repo, zh),
            avatar: spec,
        });
    }

    let discover_cb = Rc::clone(&cbs.on_discover);
    let notice_cb = Rc::clone(&cbs.on_notice);
    let bots_for_pick = existing_bots;
    let bound_for_pick = bound_paths;
    let pick_folder = move || {
        let notice = Rc::clone(&notice_cb);
        let existing_for_pick = bots_for_pick.clone();
        let bound = bound_for_pick.clone();
        spawn(async move {
            let Some(chosen) = pick_project_folder().await else {
                return;
            };
            let path_str = chosen.to_string_lossy().into_owned();
            if bound.contains(&path_str) {
                notice(
                    if zh {
                        "该项目已是你的专属机器人"
                    } else {
                        "This folder already has a dedicated Bot"
                    }
                    .into(),
                );
                return;
            }
            if manual_rows.with_untracked(|v| v.iter().any(|r| r.path == path_str)) {
                return;
            }
            let name = chosen
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Project")
                .to_owned();
            let count = manual_rows.with_untracked(Vec::len) + 1;
            let assigned = assign_distinct_project_avatars(&existing_for_pick, count);
            let avatar = assigned
                .last()
                .copied()
                .unwrap_or_else(BotAvatarSpec::global_peer);
            manual_rows.update(|v| {
                v.insert(
                    0,
                    OnboardingCandidateRow {
                        path: path_str.clone(),
                        display_path: path_str,
                        name,
                        source_hint: if zh {
                            "手动选择"
                        } else {
                            "Selected folder"
                        }
                        .into(),
                        avatar,
                    },
                );
            });
        });
    };

    let lead_row = view()
        .w_full()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(12.0))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_row()
                .items_start()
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
                        .child(peer_icon(PeerIconName::FolderOpen, 16.0, p.graphite_base)),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(tr(
                                "一键带入你的常用项目",
                                "Bring in your frequent projects",
                            ))
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                        )
                        .child(
                            text(tr(
                                "Peer 可读取本机 Claude Code、Codex 历史工作目录与 Git 仓库，为每个核心项目自动生成一只专属机器人。不写代码也可直接与总管家 Peer 对话。",
                                "Peer can scan local Claude Code/Codex history paths and Git repos to create dedicated project Bots. You can also chat directly with Peer without adding projects.",
                            ))
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(
                    secondary_button(
                        theme,
                        if discovery.scanning {
                            tr("扫描中…", "Scanning…")
                        } else if discovery.scanned {
                            tr("重新扫描", "Rescan")
                        } else {
                            tr("发现我的项目", "Discover projects")
                        },
                        Some(if discovery.scanning {
                            PeerIconName::Loader
                        } else {
                            PeerIconName::Search
                        }),
                        move || discover_cb(),
                    )
                    .test_id("onboarding-discover-projects"),
                ),
        );

    let mut body = view().w_full().flex_col().gap(px(10.0)).child(lead_row);

    if let Some(ref err) = discovery.error {
        body = body.child(
            text(err.clone())
                .text_size(px(FONT_SIZE_META))
                .text_color(p.state_danger),
        );
    }

    if discovery.scanning {
        body = body.child(
            view()
                .w_full()
                .rounded(px(RADIUS_INSET))
                .border_curve(CURVE)
                .bg(p.paper_sunken)
                .px(px(12.0))
                .py(px(10.0))
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(spinner(13.0, p.graphite_soft))
                .child(
                    text(tr(
                        "正在只读扫描本机历史项目路径与常见开发目录…",
                        "Scanning local history paths and dev directories (read-only)…",
                    ))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        );
    } else if !rows.is_empty() || discovery.scanned {
        let mut list_box = view()
            .w_full()
            .rounded(px(RADIUS_INSET))
            .border_curve(CURVE)
            .bg(p.paper_sunken)
            .p(px(10.0))
            .flex_col()
            .gap(px(6.0))
            .test_id("onboarding-discovered-list");

        if rows.is_empty() {
            list_box = list_box.child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(4.0))
                    .py(px(4.0))
                    .child(
                        text(if discovery.skipped_bound_count > 0 {
                            if zh {
                                format!(
                                    "本机发现的 {} 个项目均已绑定专属机器人，也可手动选择其他目录。",
                                    discovery.skipped_bound_count
                                )
                            } else {
                                format!(
                                    "All {} detected projects already have Bots. You can still pick another folder.",
                                    discovery.skipped_bound_count
                                )
                            }
                        } else {
                            tr(
                                "暂未发现常见开发目录中的项目，可点击右侧手动选择文件夹。",
                                "No projects found in common dev directories. Pick a folder manually.",
                            )
                            .into()
                        })
                        .flex_1()
                        .min_w_0()
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft),
                    )
                    .child(secondary_button(
                        theme,
                        tr("选择文件夹", "Pick folder"),
                        Some(PeerIconName::FolderPlus),
                        pick_folder.clone(),
                    )),
            );
        } else {
            let mut selected_drafts = Vec::new();
            for row in &rows {
                let is_created = created_paths.contains(&row.path);
                let is_checked =
                    !is_created && !unchecked_paths.with(|set| set.contains(&row.path));
                if is_checked {
                    selected_drafts.push(OnboardingProjectDraft {
                        path: row.path.clone(),
                        display_name: row.name.clone(),
                        avatar: row.avatar.to_model(),
                    });
                }

                let toggle_path = row.path.clone();
                let shuffle_path = row.path.clone();
                let cur_spec = row.avatar;
                let meta_line = if row.source_hint.is_empty() {
                    row.display_path.clone()
                } else {
                    format!("{} · {}", row.display_path, row.source_hint)
                };

                let avatar_btn = peer_pressable(
                    theme,
                    tr("切换专属猫猫花色", "Shuffle cat avatar"),
                    move || {
                        let next_spec = cur_spec.shuffled(1);
                        custom_avatars.update(|m| {
                            m.insert(shuffle_path.clone(), next_spec);
                        });
                        manual_rows.update(|v| {
                            if let Some(r) = v.iter_mut().find(|r| r.path == shuffle_path) {
                                r.avatar = next_spec;
                            }
                        });
                    },
                )
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(RADIUS_CHIP))
                .border_curve(CURVE)
                .overflow_hidden()
                .flex_shrink_0()
                .child(welcome_cat(cur_spec, dark, 28.0));

                let check_indicator = if is_created {
                    neutral_badge(theme, tr("已生成", "Created"))
                } else {
                    view()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(RADIUS_DETAIL))
                        .border_curve(CURVE)
                        .bg(if is_checked {
                            p.keycap_bg
                        } else {
                            p.control_hover
                        })
                        .items_center()
                        .justify_center()
                        .when(is_checked, |v| {
                            v.child(peer_icon(PeerIconName::Check, 11.0, p.keycap_fg))
                        })
                };

                let row_inner = view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_ROW))
                    .border_curve(CURVE)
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
                            .gap(px(10.0))
                            .child(avatar_btn)
                            .child(
                                view()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        text(row.name.clone())
                                            .text_size(px(FONT_SIZE_BODY))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .text_color(p.graphite_base),
                                    )
                                    .child(
                                        text(meta_line)
                                            .font_family(FONT_STACK_MONO)
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .truncate()
                                            .text_color(p.graphite_fade),
                                    ),
                            ),
                    )
                    .child(check_indicator);

                list_box = list_box.child(if is_created {
                    row_inner
                } else {
                    peer_pressable(theme, row.name.clone(), move || {
                        unchecked_paths.update(|set| {
                            if !set.remove(&toggle_path) {
                                set.insert(toggle_path.clone());
                            }
                        });
                    })
                    .w_full()
                    .rounded(px(RADIUS_ROW))
                    .border_curve(CURVE)
                    .hover(move |s| s.bg(p.control_fill))
                    .child(row_inner)
                });
            }

            let creating = batch_progress.as_ref().is_some_and(|b| b.in_progress);
            let batch_cb = Rc::clone(&cbs.on_batch_create);
            let count = selected_drafts.len();
            let create_label = if creating {
                if let Some(ref bp) = batch_progress {
                    if zh {
                        format!("正在孵化机器人 ({}/{})…", bp.completed, bp.total)
                    } else {
                        format!("Creating Bots ({}/{})…", bp.completed, bp.total)
                    }
                } else {
                    tr("正在生成…", "Creating…").into()
                }
            } else if zh {
                format!("为已选 {} 个项目生成专属机器人", count)
            } else {
                format!("Create {count} project Bots")
            };
            let action = PeerAsyncAction::new();
            let mut footer = view()
                .w_full()
                .pt(px(4.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(ghost_button(
                    theme,
                    tr("手动选择目录…", "Choose folder…"),
                    Some(PeerIconName::FolderPlus),
                    pick_folder.clone(),
                ));
            if count > 0 || creating {
                let drafts_for_btn = selected_drafts;
                footer = footer.child(
                    async_button(
                        theme,
                        PeerButtonVariant::Primary,
                        action,
                        create_label,
                        Some(PeerIconName::Plus),
                        move |_| {
                            if !drafts_for_btn.is_empty() {
                                batch_cb(drafts_for_btn.clone());
                            }
                        },
                    )
                    .test_id("onboarding-batch-create-bots"),
                );
            }
            list_box = list_box.child(footer);

            if let Some(ref bp) = batch_progress
                && !bp.in_progress
                && (!bp.created_paths.is_empty() || !bp.failed_paths.is_empty())
            {
                let summary_msg = if bp.failed_paths.is_empty() {
                    if zh {
                        format!(
                            "已生成 {} 只专属项目机器人，进入主界面即可在左侧直接对话。",
                            bp.created_paths.len()
                        )
                    } else {
                        format!("Created {} dedicated project Bots.", bp.created_paths.len())
                    }
                } else if zh {
                    format!(
                        "已生成 {} 只，{} 个目录创建失败（可重试）。",
                        bp.created_paths.len(),
                        bp.failed_paths.len()
                    )
                } else {
                    format!(
                        "Created {}, {} failed (retryable).",
                        bp.created_paths.len(),
                        bp.failed_paths.len()
                    )
                };
                list_box = list_box.child(
                    view()
                        .px(px(6.0))
                        .pt(px(2.0))
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(
                            if bp.failed_paths.is_empty() {
                                PeerIconName::Check
                            } else {
                                PeerIconName::Warning
                            },
                            13.0,
                            if bp.failed_paths.is_empty() {
                                p.state_success
                            } else {
                                p.state_warn
                            },
                        ))
                        .child(text(summary_msg).text_size(px(FONT_SIZE_META)).text_color(
                            if bp.failed_paths.is_empty() {
                                p.state_success
                            } else {
                                p.state_warn
                            },
                        )),
                );
            }
        }

        body = body.child(list_box);
    } else {
        // Before first click, also allow direct manual folder selection without scanning.
        body = body.child(view().pl(px(41.0)).flex_row().child(ghost_button(
            theme,
            tr(
                "或手动选择一个项目文件夹…",
                "Or choose a project folder manually…",
            ),
            Some(PeerIconName::FolderPlus),
            pick_folder,
        )));
    }

    // `syncRuntimeQuotas` neutral checkbox (zero blue!)
    let quota_sig = signal(sync_runtime_quotas);
    let quota_cb = Rc::clone(&cbs.on_toggle_sync_quotas);
    let quota_row = view().w_full().pl(px(37.0)).child(
        native_checkbox_on_change(
            theme,
            quota_sig,
            tr(
                "同步显示已登录引擎的订阅额度与恢复周期（5 小时窗 / 周限额，仅本机读取）",
                "Sync subscription quotas & reset windows for signed-in engines (local read-only)",
            ),
            Rc::new(move |next| quota_cb(next)),
        )
        .test_id("onboarding-sync-quotas-checkbox"),
    );

    body.child(quota_row)
}
