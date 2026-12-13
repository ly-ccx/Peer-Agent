use super::*;
use crate::session::rows;
use nsh_base::{DiffLayout, DiffViewApi, DiffViewEvent, diff_view};

pub(super) fn handoff_card(s: Session) -> View {
    let c = s.card.get();
    let h = &c["handoff"];
    let reason = string(
        h.get("stoppedReason")
            .filter(|v| v.is_string())
            .unwrap_or(&h["status"]),
    );
    let (heading_text, green) = match h["status"].as_str() {
        Some("already_landed") => ("改动已合入，等待确认", true),
        Some("published_branch") => ("任务分支已推送", true),
        Some("closed_external") => ("已在外部完成合回", true),
        Some("delivered") => ("已合回目标分支", true),
        _ => match reason.as_str() {
            "merge_conflict" => ("合回遇到文件冲突", false),
            "target_workspace_dirty" => ("目标工作区有未提交改动", false),
            "target_branch_mismatch" | "branch_mismatch" => {
                ("合回已暂停，当前分支与基线不一致", false)
            }
            _ if h["branchMismatch"] == true || h["status"] == "branch_mismatch" => {
                ("当前分支与任务基线不一致", false)
            }
            _ if reason.is_empty() || reason == "ready" => ("改动已就绪", false),
            _ => ("合回已暂停，请核对工作区", false),
        },
    };
    let mut panel = view()
        .gap(px(9.))
        .p(px(18.))
        .rounded(px(16.))
        .bg(WASH)
        .child(
            row()
                .child(view().size(px(9.)).rounded_full().bg(rgb(if green {
                    0x739c7b
                } else {
                    0xc78e42
                })))
                .child(title(heading_text))
                .child(view().flex_1())
                .child(chip("查看任务", move || s.inspect_task())),
        )
        .child(heading(string(&h["title"])))
        .child(label(
            format!(
                "当前分支    {}     任务基线    {}",
                string(&h["targetBranch"]),
                string(&h["baseRef"])
            ),
            13.,
            SOFT,
        ));
    if let Some(branch) = h["alreadyLandedOn"]["ref"].as_str() {
        panel = panel.child(label(format!("已在 {branch} 检出改动"), 14., INK))
    }
    if h["dirtySummary"].is_object() {
        let d = &h["dirtySummary"];
        panel = panel.child(label(
            format!(
                "工作区有 {} 处修改、{} 个未跟踪文件",
                d.get("trackedModified").unwrap_or(&d["modifiedCount"]),
                d.get("untrackedFiles").unwrap_or(&d["untrackedCount"])
            ),
            14.,
            INK,
        ));
    }
    if reason == "merge_conflict" {
        let names = rows(&h["conflictFiles"])
            .iter()
            .map(string)
            .collect::<Vec<_>>()
            .join("、");
        panel = panel.child(label(format!("冲突文件    {names}"), 14., INK))
    }
    let choices = rows(&h["actions"]);
    let mut actions = row().pt_1();
    let mut extra = view().gap_1();
    let mut overflow = false;
    let mut primary = false;
    for a in choices {
        let key = string(&a);
        let name = match key.as_str() {
            "merge_now" => "合回改动",
            "merge_to_base_branch" => "合回基线分支",
            "mark_already_landed" => "确认已合入",
            "publish_branch_for_pr" => "推送任务分支以发起 PR",
            "recheck_target" => "重新检查",
            "defer" => "稍后处理",
            "resolve_conflict_in_task" => "让任务解决冲突",
            "handle_manually" => "我自己处理",
            "discard_changes" => "放弃这次改动",
            _ => continue,
        };
        let more = matches!(
            key.as_str(),
            "publish_branch_for_pr" | "handle_manually" | "discard_changes" | "defer"
        ) || (key == "mark_already_landed" && h["status"] != "already_landed");
        let act = button(name, move || {
            s.composer.menu.set(false);
            s.handoff(&key)
        })
        .px_3()
        .py_2();
        if more {
            overflow = true;
            extra = extra.child(act.justify_start().child(label(name, 14., INK)))
        } else if primary {
            actions = actions.child(act.child(label(name, 14., INK)))
        } else {
            primary = true;
            actions = actions.child(act.bg(INK).child(label(name, 14., PAPER)))
        }
    }
    if overflow {
        actions = actions.child(chip("更多操作", move || {
            s.composer.menu.update(|v| *v = !*v)
        }))
    }
    if primary || overflow {
        panel = panel.child(actions)
    }
    if overflow && s.composer.menu.get() {
        panel = panel.child(extra)
    }
    if s.review.confirm.get() == c["cardId"] {
        panel = panel.child(
            row()
                .p_3()
                .bg(PAPER)
                .rounded(px(12.))
                .child(title("将丢弃任务分支的改动，确定继续？"))
                .child(view().flex_1())
                .child(chip("取消", move || s.review.confirm.set(String::new())))
                .child(
                    button("确认放弃", move || s.handoff("discard_changes"))
                        .p_3()
                        .bg(rgb(0xa53332))
                        .child(label("确认放弃", 14., tone(0xffffff, 0xffffff))),
                ),
        );
    }
    panel
}

pub(super) fn scroll(s: Session, file: &str) {
    if let Some(api) = s.review.diff.api::<DiffViewApi>() {
        if file == "middle" {
            api.set_scroll_offset(Point {
                x: px(0.),
                y: px(5400.),
            })
        } else {
            api.scroll_to_file(file.into())
        }
        println!(
            "{}",
            serde_json::json!({"file":file,"files":api.files().len(),"hunks":api.hunks().len()})
        );
    }
}
pub(super) fn delivery(s: Session) -> View {
    let patch = std::env::var("NSH_LAB_DIFF").unwrap_or_default();
    let mut nav = row().child(title("变更文件"));
    for name in patch.lines().filter_map(|line| {
        line.strip_prefix("diff --git a/")?
            .split_once(" b/")
            .map(|(_, v)| v.to_owned())
    }) {
        let file = name.clone();
        nav = nav.child(
            button("定位文件", move || scroll(s, &file))
                .bg(WASH)
                .px_3()
                .py_2()
                .child(label(name, 13., INK)),
        )
    }
    let mut body = view()
        .flex_1()
        .gap(px(13.))
        .px_6()
        .pb_4()
        .child(heading("工作区索引"))
        .child(
            row()
                .items_start()
                .child(
                    view().flex_1().gap_2().child(title("spec.md")).child(
                        text(move || s.spec.get())
                            .text_size(px(13.))
                            .text_color(SOFT),
                    ),
                )
                .child(
                    view().flex_1().gap_2().child(title("report.v1.md")).child(
                        text(move || s.report.get())
                            .text_size(px(13.))
                            .text_color(INK),
                    ),
                ),
        );
    if !patch.is_empty() {
        let diff = patch_view(s, patch);
        body = body
            .child(nav)
            .child(view().flex_1().overflow_hidden().child(diff));
    }
    body
}

pub(super) fn patch_view(s: Session, patch: String) -> impl IntoElement {
    diff_view()
        .component_ref(&s.review.diff)
        .patch(SharedString::from(patch))
        .layout(DiffLayout::Unified)
        .line_numbers(true)
        .on_scroll(|event: &DiffViewEvent| {
            if let DiffViewEvent::Scroll(o, c, v) = event {
                println!(
                    "{}",
                    serde_json::json!({"diffY":o.y.0,"content":c.height.0,"viewport":v.height.0})
                );
            }
        })
        .size_full()
}
