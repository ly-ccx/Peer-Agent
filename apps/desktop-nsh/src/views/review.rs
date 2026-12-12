use super::*;
use crate::session::rows;
use nsh_base::{DiffLayout, DiffViewApi, DiffViewEvent, diff_view};

pub(super) fn handoff_card(s: Session) -> View {
    let c = s.card.get();
    let h = &c["handoff"];
    let reason = string(&h["stoppedReason"]);
    let mut panel = view()
        .gap(px(17.))
        .p(px(26.))
        .rounded(px(18.))
        .bg(WASH)
        .child(
            row()
                .child(view().size(px(9.)).rounded_full().bg(rgb(0xc78e42)))
                .child(title(match reason.as_str() {
                    "merge_conflict" => "合回遇到文件冲突",
                    "target_workspace_dirty" => "合回已暂停",
                    _ => "改动已就绪",
                }))
                .child(view().flex_1())
                .child(label(reason.clone(), 13., SOFT)),
        )
        .child(heading(string(&h["title"])))
        .child(label(
            format!("任务   {}", string(&c["refs"]["sessionId"])),
            13.,
            SOFT,
        ))
        .child(label(
            format!("目标分支     {}", string(&h["targetBranch"])),
            15.,
            INK,
        ))
        .child(label(
            format!(
                "任务基线     {}     {}",
                string(&h["baseRef"]),
                if h["baseDiverged"] == true {
                    "已分叉"
                } else {
                    ""
                }
            ),
            14.,
            SOFT,
        ));
    if reason == "target_workspace_dirty" {
        let d = &h["dirtySummary"];
        panel = panel
            .child(title(format!(
                "目标工作区有 {} 处修改、{} 个未跟踪文件",
                d["modifiedCount"], d["untrackedCount"]
            )))
            .child(label("请先提交或搁置本地改动，再重新检查。", 14., SOFT));
    } else if reason == "merge_conflict" {
        panel = panel.child(title("Git 已中止合并，目标工作区已恢复。"));
        let mut files = rows(&h["conflictFiles"])
            .iter()
            .map(string)
            .collect::<Vec<_>>();
        files.sort();
        files.dedup();
        for file in files {
            panel = panel.child(
                row()
                    .child(icon(peer_svg!("fileText"), 16., SOFT))
                    .child(label(file, 14., INK)),
            );
        }
    }
    let mut actions = row().pt_2();
    for a in rows(&h["actions"]) {
        let key = string(&a);
        let name = match key.as_str() {
            "merge_now" => "合回改动",
            "recheck_target" => "重新检查",
            "defer" => "稍后处理",
            "resolve_conflict_in_task" => "让任务解决冲突",
            "handle_manually" => "我自己处理",
            "discard_changes" => "放弃这次改动",
            _ => continue,
        };
        let primary = matches!(
            key.as_str(),
            "merge_now" | "recheck_target" | "resolve_conflict_in_task"
        );
        let action = button(name, move || s.handoff(&key))
            .px_4()
            .py_3()
            .bg(if primary { INK } else { PAPER })
            .child(label(name, 14., if primary { PAPER } else { INK }));
        actions = actions.child(action);
    }
    panel = panel.child(
        actions
            .child(view().flex_1())
            .child(chip("查看任务", move || s.inspect_task())),
    );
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

pub(super) fn decision(s: Session) -> View {
    let r = s.review;
    let g = r.gate.get();
    let mut panel = view()
        .gap(px(18.))
        .p(px(32.))
        .child(heading("需要你拍板"))
        .child(label(string(&g["contextMd"]), 15., SOFT));
    for (i, q) in rows(&g["questions"]).iter().enumerate() {
        let mut line = row().child(view().w(px(215.)).child(title(string(&q["prompt"]))));
        for o in rows(&q["options"]) {
            let id = string(&o["id"]);
            let active = id.clone();
            line = line.child(
                button("选择", move || r.choices.update(|v| v[i] = id.clone()))
                    .px_4()
                    .py_3()
                    .bg(WASH)
                    .style_when(
                        move || r.choices.with(|v| v.get(i) == Some(&active)),
                        |v| v.bg(tone(0xd3e8dc, 0x305045)),
                    )
                    .child(label(string(&o["label"]), 14., INK)),
            );
        }
        panel = panel.child(line);
    }
    panel
        .child(
            view().rounded(px(14.)).bg(WASH).p_4().child(
                input()
                    .focus_within(keyboard_ring)
                    .multiline(true)
                    .placeholder("补充说明将替代附加条件选项")
                    .placeholder_color(|| color(SOFT))
                    .h(px(92.))
                    .text_color(INK)
                    .text_size(px(15.))
                    .caret_color(|| color(INK))
                    .value(move || r.notes.get())
                    .on_change(move |v: &str| r.notes.set(v.into()))
                    .on_composition_change(move |c: &Composition| {
                        s.composing.set(c.composing);
                        println!("{}", serde_json::json!({"gateIme":c.composing}));
                    })
                    .submit_behavior(SubmitBehavior::Submit)
                    .on_submit(move |_: &str| s.answer(false)),
            ),
        )
        .child(
            row()
                .child(label("Enter 提交      Shift + Enter 换行", 13., SOFT))
                .child(view().flex_1())
                .child(
                    button("提交决定", move || s.answer(false))
                        .px_4()
                        .py_3()
                        .bg(INK)
                        .child(label("提交决定", 14., PAPER)),
                ),
        )
        .child(text(move || r.reply.get()).text_color(INK))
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
        let diff=diff_view().component_ref(&s.review.diff)
            .patch(SharedString::from(patch))
            .layout(DiffLayout::Unified)
            .line_numbers(true)
            .on_scroll(|event:&DiffViewEvent|{
                if let DiffViewEvent::Scroll(o,c,v)=event{
                    println!("{}",serde_json::json!({"diffY":o.y.0,"content":c.height.0,"viewport":v.height.0}));
                }
            }).size_full();
        body = body
            .child(nav)
            .child(view().flex_1().overflow_hidden().child(diff));
    }
    body
}
