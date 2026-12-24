//! The two entry points share one workspace-bound confirmation and receipt.
use super::{
    airspace::OverlayAirspaceCoordinator,
    controls::{frost_checkbox, secondary_button, status_dot},
    i18n::Locale,
    runtime_fields::RuntimeFields,
    shell_wave4::SettingsDispatch,
    theme::{FrostTheme, StatusTone},
};
use crate::state::{AppCommand, CheckoutAction};
use nsh_core::{element::View, geometry::px, prelude::*};
use serde_json::Value;

#[derive(Clone, Copy)]
pub(super) struct Dialog {
    target: Signal<Option<(String, Value)>>,
    dirty: Signal<bool>,
    pending: Signal<Option<String>>,
    failure: Signal<Option<String>>,
    rows: Memo<std::collections::HashMap<String, Vec<Value>>>,
}
impl Dialog {
    pub fn dismiss(self) -> bool {
        if self.target.get_untracked().is_none() {
            return false;
        }
        if self.pending.get_untracked().is_none() {
            self.target.set(None);
        }
        true
    }
}
pub(super) fn mount(airspace: OverlayAirspaceCoordinator, fields: RuntimeFields) -> Dialog {
    let d = Dialog {
        target: signal(None),
        dirty: signal(false),
        pending: signal(None),
        failure: signal(None),
        rows: computed(move || fields.live.with(|s| s.fenced_checkouts.clone())),
    };
    effect(move || airspace.set_open("owner-checkout", d.target.get().is_some()));
    effect(move || {
        let Some(request) = d.pending.get() else {
            return;
        };
        if let Some((key, v)) = fields.live.with(|s| s.checkout_reply.clone())
            && key == request
        {
            d.pending.set(None);
            if d.target
                .get_untracked()
                .is_some_and(|(_, r)| action_for(&r, false).accepted(&v))
            {
                d.target.set(None);
            } else {
                d.failure
                    .set(Some(v["code"].as_str().unwrap_or_default().into()));
                if let Some((ws, _)) = d.target.get_untracked()
                    && v["candidate"].is_object()
                {
                    d.dirty.set(false);
                    d.target.set(Some((ws, v["candidate"].clone())));
                }
            }
        }
    });
    provide_context(d);
    d
}
fn label(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().into()
}
fn action_for(row: &Value, allow_dirty: bool) -> CheckoutAction {
    if row["clearMode"] == "clear_record_only" {
        CheckoutAction::ClearRecord
    } else {
        CheckoutAction::RemoveDirectory { allow_dirty }
    }
}
fn dirty(v: &Value) -> bool {
    v["gitStateUnknown"] == true || v["dirty"] == true || v["aheadCount"].as_u64().unwrap_or(0) > 0
}
fn error(code: &str, zh: bool) -> &'static str {
    let (cn, en) = match code {
        "LIVE_PORT_PROCESS_DETECTED" => (
            "请先停止占用端口的进程",
            "Stop the listening process first.",
        ),
        "LIVE_PROCESS_DETECTED" => (
            "请先停止目录内的进程",
            "Stop processes in this directory first.",
        ),
        "ACTIVE_RUN_PRESENT" => (
            "仍有运行或资源占用，请稍后复核",
            "A run or resource is still active. Check again later.",
        ),
        "WORKTREE_DIRTY_CONFIRMATION_REQUIRED" => (
            "目录已变更，请核对后重新确认",
            "Changes detected. Review before confirming.",
        ),
        "worktree_cleanup_reconciliation_required" => (
            "目录删除未完成，请检查文件锁后重试",
            "Removal incomplete. Check file locks and retry.",
        ),
        "PRIMARY_WORKTREE_FORBIDDEN" => {
            ("主仓库受保护，不能删除", "Primary repository is protected.")
        }
        "UNSAFE_WORKTREE_PATH" => (
            "目录或分支不符合托管范围",
            "Directory or branch outside managed scope.",
        ),
        "WORKTREE_PATH_ALIAS" => (
            "目录路径与原登记写法不同",
            "Path differs from the registered spelling.",
        ),
        "WORKTREE_SYMLINK" => (
            "目录已变为符号链接",
            "The directory is now a symbolic link.",
        ),
        "WORKTREE_IDENTITY_CHANGED" => ("原目录已被替换", "The original directory was replaced."),
        "WORKTREE_OWNERSHIP_MISSING" => ("缺少目录归属凭据", "Directory ownership is unverified."),
        "UNMANAGED_WORKTREE_FORBIDDEN" => (
            "目录登记与原任务不匹配",
            "Registration differs from the original task.",
        ),
        "PLAN_UNAVAILABLE" | "INVALID_PLAN" => {
            ("找不到原执行计划", "Original execution plan unavailable.")
        }
        "PLAN_SCOPE_MISMATCH" => (
            "原任务不属于当前工作区",
            "Task belongs to a different workspace.",
        ),
        "ISOLATION_BLOCKED" => ("仓库绑定已改变", "Repository binding changed."),
        "OPERATION_CHECK_FAILED" => (
            "无法读取原运行的目录操作记录",
            "Cannot read checkout operation history.",
        ),
        "RESOURCE_CHECK_FAILED" => (
            "无法核实目录占用，请检查仓库路径",
            "Check repository paths and resource access.",
        ),
        "PROCESS_CHECK_FAILED" => (
            "无法读取受管进程记录",
            "Managed process records unavailable.",
        ),
        "PORT_SCAN_UNAVAILABLE" => (
            "无法检查监听端口，请复核权限",
            "Check permissions to inspect listening ports.",
        ),
        "WORKTREE_FENCED" => (
            "仍有关联任务保护此目录",
            "Another task still protects this directory.",
        ),
        "worktree_resource_busy" => (
            "其他操作正在使用仓库",
            "Another operation is using this repository.",
        ),
        "worktree_resource_lock_unavailable" => (
            "无法锁定仓库，请检查访问权限",
            "Could not lock the repository.",
        ),
        "OWNER_CONFIRMATION_REQUIRED" => ("请先确认没有残留进程", "Confirm no processes remain."),
        "REMOVAL_PENDING" => ("已有删除操作待复核", "Removal already pending."),
        "RECORD_ALREADY_CLEARED" => (
            "记录已解除，不再允许删除目录",
            "Record cleared. Removal no longer allowed.",
        ),
        "offline" => ("本地服务未连接", "Local service disconnected."),
        "VERSION_CONFLICT" | "IDEMPOTENCY_CONFLICT" => {
            ("记录已变化，请重新复核", "Record changed. Review again.")
        }
        _ => (
            "未取得处置回执，请重新复核",
            "No cleanup receipt. Review again.",
        ),
    };
    if zh { cn } else { en }
}
pub(super) fn section(
    theme: Signal<FrostTheme>,
    locale: Locale,
    ws: &str,
    matter: Option<&str>,
) -> Option<View> {
    let d = use_context::<Dialog>()?;
    let send = use_context::<SettingsDispatch>()?;
    let rows = d
        .rows
        .get()
        .remove(ws)?
        .into_iter()
        .filter(|r| {
            matter.is_none_or(|id| {
                r["matterId"] == id
                    || r["matterIds"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|m| m == id))
            })
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return None;
    }
    let p = theme.get().palette();
    let zh = locale.is_zh();
    let tr = |c: &'static str, e: &'static str| if zh { c } else { e };
    let mut body = view()
        .test_id("protected-checkouts")
        .w_full()
        .flex_col()
        .gap(px(8.))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(7.))
                .w_full()
                .justify_between()
                .child(
                    text(tr("待清理工作目录", "Protected Worktrees"))
                        .text_color(p.graphite_base)
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    text(rows.len().to_string())
                        .text_size(px(12.))
                        .text_color(p.graphite_soft),
                ),
        );
    for row in rows {
        let title = match row["matterNumber"].as_u64() {
            Some(n) => format!("#{n} {}", label(&row, "matterTitle")),
            None => label(&row, "matterTitle"),
        };
        let record = row["clearMode"] == "clear_record_only";
        let can = row["canOwnerManualClear"] == true
            && matches!(
                row["clearMode"].as_str(),
                Some("remove_directory" | "clear_record_only") | None
            );
        let (tone, state) = if record {
            (StatusTone::Warning, tr("仅解记录", "Record only"))
        } else if !can && (row["activeRunPresent"] == true || row["liveProcessDetected"] == true) {
            (StatusTone::Error, tr("运行中", "Running"))
        } else if !can {
            (StatusTone::Warning, tr("需复核", "Check"))
        } else if dirty(&row) || row["directoryExists"] == false {
            (StatusTone::Warning, tr("旧残留", "Residual"))
        } else {
            (StatusTone::Success, tr("目录干净", "Clean"))
        };
        let ws1 = ws.to_owned();
        let ws2 = ws1.clone();
        let review = send.clone();
        let sessions = serde_json::from_value::<Vec<String>>(row["fenceSessionIds"].clone())
            .unwrap_or_default();
        let mid = label(&row, "matterId");
        let target = row.clone();
        let action = if record {
            tr("解除记录", "Clear record")
        } else {
            tr("确认删除", "Delete")
        };
        let reason = if row["fenceCount"] == 0 {
            tr("删除未完成", "Removal incomplete")
        } else if row["legacyMissingProof"] == true {
            tr("缺少退出证明", "Missing exit proof")
        } else {
            tr("待复核", "Review pending")
        };
        let ports_label: Option<String> = row["listeningPorts"]
            .as_array()
            .filter(|a| !a.is_empty())
            .map(|a| {
                let list: Vec<String> = a
                    .iter()
                    .filter_map(|v| v.as_u64().map(|n| n.to_string()))
                    .take(4)
                    .collect();
                if zh {
                    format!("监听端口 {}", list.join(", "))
                } else {
                    format!("Listening ports {}", list.join(", "))
                }
            });
        let no_live_usage = row["liveProcessDetected"] != true && ports_label.is_none();
        let risk = if record {
            Some(error(&label(&row, "directoryBlockedReason"), zh).to_owned())
        } else if !can {
            if let Some(ports) = ports_label {
                Some(ports)
            } else if no_live_usage && row["legacyMissingProof"] == true {
                Some(
                    tr(
                        "未检测到存活进程或监听端口（历史记录缺少退出证明，复核后可核销）",
                        "No live process or port detected (missing legacy exit proof; review to reconcile).",
                    )
                    .to_owned(),
                )
            } else {
                Some(error(&label(&row, "blockedReason"), zh).to_owned())
            }
        } else if row["gitStateUnknown"] == true {
            Some(
                tr(
                    "无法读取 Git 状态，删除后不可恢复",
                    "Git status unavailable. Deletion is permanent.",
                )
                .to_owned(),
            )
        } else if row["directoryExists"] == false {
            Some(
                tr(
                    "目录已移除，仅清理登记",
                    "Directory missing. Remove registration.",
                )
                .to_owned(),
            )
        } else if dirty(&row) {
            Some(
                tr(
                    "仍有未提交或未合入的改动",
                    "Uncommitted or unmerged changes remain.",
                )
                .to_owned(),
            )
        } else {
            None
        };
        let meta = format!("{} · {reason}", label(&row, "shortId"));
        let review_action = super::controls::PeerAsyncAction::new();
        let review_seq_seen = signal(0u64);
        if let Some(fields) = use_context::<RuntimeFields>() {
            let ra = review_action.clone();
            effect(move || {
                let notice = fields.live.with(|s| s.checkout_review_notice.clone());
                if let Some((seq, msg, is_err)) = notice
                    && let Some(op_id) = ra.state.with_untracked(|st| st.op_id())
                    && seq > review_seq_seen.get_untracked()
                {
                    review_seq_seen.set(seq);
                    if is_err {
                        ra.settle_error(op_id, msg, true, false);
                    } else {
                        ra.settle_success(op_id, Some(msg));
                    }
                }
            });
        }
        body = body.child(
            super::surface_effects::sheet(theme)
                .test_id(&format!("cleanup-card-{}", label(&row, "shortId")))
                .w_full()
                .rounded(px(super::theme::RADIUS_INSET))
                .border_t(px(0.))
                .px(px(14.))
                .py(px(12.))
                .flex_col()
                .gap(px(6.))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            text(title)
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(text(state).flex_shrink_0().text_size(px(12.)).text_color(
                            if tone == StatusTone::Error {
                                p.dot_color(tone)
                            } else {
                                p.recessed_status_ink(tone)
                            },
                        )),
                )
                .child(text(meta).text_size(px(12.)).text_color(p.graphite_soft))
                .children(risk.map(|r| {
                    text(r)
                        .w_full()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(p.graphite_soft)
                }))
                .child(
                    view()
                        .w_full()
                        .pt(px(4.))
                        .flex_row()
                        .justify_end()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            super::controls::async_button(
                                theme,
                                super::controls::PeerButtonVariant::Secondary,
                                review_action,
                                tr("复核", "Review"),
                                Some(super::icons::PeerIconName::Refresh),
                                move |_op| {
                                    (review.0)(AppCommand::ReviewWorkerExit(
                                        ws1.clone(),
                                        mid.clone(),
                                        sessions.clone(),
                                    ))
                                },
                            )
                            .h(px(28.))
                            .px(px(10.))
                            .test_id(&format!("owner-review-{}", label(&row, "worktreeId"))),
                        )
                        .when(can, |v| {
                            v.child(
                                secondary_button(theme, action, None, move || {
                                    d.failure.set(None);
                                    d.dirty.set(false);
                                    d.target.set(Some((ws2.clone(), target.clone())))
                                })
                                .h(px(28.))
                                .px(px(10.))
                                .test_id(&format!("owner-open-{}", label(&row, "worktreeId"))),
                            )
                        }),
                ),
        );
    }
    Some(body)
}
pub(super) fn overlay(
    theme: Signal<FrostTheme>,
    fields: RuntimeFields,
    d: Dialog,
) -> impl IntoElement {
    let locale = computed(move || fields.live.with(|s| Locale::from_code(&s.locale)));
    let dispatch = use_context::<SettingsDispatch>();
    let retained = signal(None);
    let presence = super::motion::Presence::modal(move || {
        if let Some(row) = d.target.get() {
            retained.set(Some(row));
            true
        } else {
            false
        }
    });
    dynamic(move || {
        if !presence.mounted.get() {
            return None;
        }
        let (ws, row) = retained.get()?;
        let zh = locale.get().is_zh();
        let tr = |c: &'static str, e: &'static str| if zh { c } else { e };
        let p = theme.get().palette();
        let busy = d.pending.get().is_some();
        let record = row["clearMode"] == "clear_record_only";
        let changed = !record && dirty(&row);
        let allowed = !busy && (!changed || d.dirty.get()) && row["canOwnerManualClear"] == true;
        let info = |key: &str, value: String, tone: Option<StatusTone>| {
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    text(key.to_owned())
                        .w(px(88.))
                        .text_size(px(13.))
                        .text_color(p.graphite_soft),
                )
                .children(tone.map(|t| status_dot(t, 7., None, p)))
                .child(
                    text(value)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .text_color(p.graphite_base),
                )
        };
        let task = row["matterNumber"]
            .as_u64()
            .map(|n| format!("#{n}  {}", label(&row, "matterTitle")))
            .unwrap_or_else(|| tr("无关联任务", "No linked task").into());
        let unverified = row["gitStateUnknown"] == true;
        let scan_missing = row["portScanUnavailable"] == true;
        let state = if record {
            error(&label(&row, "directoryBlockedReason"), zh).into()
        } else if unverified {
            tr(
                "无法读取 Git 状态，删除后不可恢复",
                "Git status unavailable. Deletion is permanent.",
            )
            .into()
        } else if changed {
            let a = &row["uncommittedCount"];
            let b = &row["aheadCount"];
            if zh {
                format!("{a} 处未提交改动，{b} 笔未合入提交")
            } else {
                format!("{a} uncommitted changes, {b} unmerged commits")
            }
        } else if row["directoryExists"] == false {
            tr(
                "目录已移除，仅清理登记",
                "Directory missing. Remove registration.",
            )
            .into()
        } else {
            tr("目录干净，无未提交改动", "Clean, no uncommitted changes").into()
        };
        let path = label(&row, "worktreePath");
        let blocked = row["blockedReason"].as_str();
        let summary = view()
            .w_full()
            .p(px(16.))
            .rounded(px(super::theme::RADIUS_INSET))
            .bg(p.control_fill)
            .flex_col()
            .gap(px(12.))
            .child(info(tr("关联任务", "Task"), task, None))
            .child(info(
                tr("工作树", "Worktree"),
                format!("{} · {}", label(&row, "shortId"), label(&row, "branch")),
                None,
            ))
            .child(info(tr("目录", "Directory"), path, None))
            .child(info(
                tr("目录状态", "Changes"),
                state,
                Some(if changed || record {
                    StatusTone::Warning
                } else {
                    StatusTone::Success
                }),
            ))
            .child(info(
                tr("进程检查", "Processes"),
                blocked
                    .map_or_else(
                        || {
                            if scan_missing {
                                return tr(
                                    "未能自动扫描本地端口，请确认无残留进程",
                                    "Port scan unavailable. Confirm no processes remain.",
                                );
                            }
                            tr(
                                "宿主未检测到登记中的活跃进程或占用端口",
                                "No registered live processes or listening ports detected",
                            )
                        },
                        |code| error(code, zh),
                    )
                    .into(),
                Some(if blocked.is_some() {
                    StatusTone::Error
                } else if scan_missing {
                    StatusTone::Warning
                } else {
                    StatusTone::Success
                }),
            ))
            .child(info(
                tr("保护原因", "Protection"),
                if row["legacyMissingProof"] == true {
                    tr(
                        "历史运行缺少进程退出证明，助手无法自动删除",
                        "Missing exit proof prevents automatic removal",
                    )
                } else {
                    tr("历史运行仍需人工复核", "Manual verification required")
                }
                .into(),
                Some(StatusTone::Warning),
            ));
        let id = label(&row, "worktreeId");
        let send = dispatch.clone()?;
        let title = if record && busy {
            tr("正在核验并解除…", "Checking and clearing…")
        } else if record {
            tr(
                "确认无活进程并解除记录",
                "Confirm no live processes and clear",
            )
        } else if busy {
            tr("正在核验并删除…", "Checking and removing…")
        } else {
            tr(
                "确认无活进程并删除目录",
                "Confirm no live processes and delete",
            )
        };
        let submit = if record {
            crate::ui::controls::PeerButton::secondary(theme, title)
        } else {
            crate::ui::controls::PeerButton::danger(theme, title)
        }
        .height(32.0)
        .padding_x(12.0)
        .disabled(!allowed)
        .on_press(move || {
            if !presence.interactive.get_untracked()
                || d.pending.get_untracked().is_some()
                || changed && !d.dirty.get_untracked()
            {
                return;
            }
            let key = super::shell::next_op_id("owner-remove");
            d.pending.set(Some(key.clone()));
            d.failure.set(None);
            (send.0)(AppCommand::OwnerRemoveCheckout(
                ws.clone(),
                id.clone(),
                action_for(&row, changed && d.dirty.get_untracked()),
                key,
            ));
        })
        .build()
        .test_id("owner-confirm");
        Some(view().absolute().inset_0().pointer_events(move||presence.pointer()).accessibility_elements_hidden(move||!presence.interactive.get())
        .child(
            crate::ui::controls::PeerOverlayBackdrop::scrim(theme, move || {
                d.dismiss();
            })
            .scrim_opacity(presence.scrim)
            .interactive_when(move || presence.interactive.get())
            .build(),
        )
        .items_center()
        .justify_center()
        .child(
            crate::ui::controls::peer_overlay_content(
                presence.bind(view()).test_id("owner-dialog").w(px(548.)).rounded(px(super::theme::RADIUS_POPOVER)).p(px(24.)).flex_col().gap(px(16.)).bg(p.paper_raised)
                .child(text(if record{tr("仅解除历史保护记录？","Clear the protection record?")}else{tr("确认删除工作目录？","Delete this worktree?")}).text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(p.graphite_base))
                .child(summary)
                .child(text(if record {tr("未能核实磁盘目录归属。仅清理 Peer 内的历史保护记录，不删除磁盘上的任何文件。请确认没有残留进程。","Ownership could not be verified. Only the Peer protection record will be cleared. No files will be deleted. Confirm no processes remain.")}else{tr("此确认仅作用于当前目录，不会放宽助手自动删除受保护目录的安全规则。请确认该目录下没有你手动启动的残留进程。","This applies only to this directory. Automatic cleanup remains protected. Confirm that no processes you started here are still running.")}).text_color(p.graphite_soft).text_size(px(13.)).w_full())
                .when(changed,|v|v.child(frost_checkbox(theme,d.dirty,if unverified {tr("已知晓目录状态无法核验且删除后不可恢复","I understand that this directory cannot be verified and deletion is permanent.")}else{tr("我已知晓未提交改动或未合入提交将被永久删除","I understand that uncommitted changes and unmerged commits will be lost.")}).test_id("owner-dirty")))
                .children(d.failure.get().map(|code|text(error(&code,zh)).text_color(p.state_danger).text_size(px(13.))))
                .child(view().w_full().flex_row().justify_end().gap(px(8.)).child(secondary_button(theme,tr("取消","Cancel"),None,move||{d.dismiss();})).child(submit))
            ),
        ))
    })
}
