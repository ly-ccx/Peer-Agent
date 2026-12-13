use super::*;
use crate::session::rows;

fn stage(m: &V) -> String {
    if m["openGate"].is_object() {
        return "需要你拍板".into();
    }
    let state = m["lifecycleState"]
        .as_str()
        .or(m["status"].as_str())
        .unwrap_or("—");
    match state {
        "pending" => "待开始",
        "in_review" => "待复核",
        "in_progress" | "running" => "进行中",
        "delivered" => "已交付",
        "cancelled" => "已取消",
        "waiting" => "等待中",
        other => other,
    }
    .into()
}
fn name(m: &V) -> String {
    format!("#{}    {}", m["number"], string(&m["title"]))
}
fn changes(s: Session) -> View {
    let diff = s.review.changes.get();
    let mut body = view().flex_1().gap_3();
    let report = s.report.get();
    let m = s.detail.get();
    let patch = crate::matter::patch(&report).filter(|_| {
        m["latestDiffArtifact"].is_null()
            || m["latestDiffArtifact"]["runId"] == m["latestReportArtifact"]["runId"]
    });
    let files = rows(&diff["files"]);
    if diff["diffStatus"] == "ready" {
        body = body.child(label(
            format!(
                "{} 个文件     新增 {} 行     删除 {} 行{}",
                diff["filesChanged"],
                diff["insertions"],
                diff["deletions"],
                if diff["truncated"] == true {
                    "    部分文件"
                } else {
                    ""
                }
            ),
            14.,
            SOFT,
        ))
    }
    let mut nav = row().flex_wrap();
    let paths = patch
        .as_deref()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("diff --git a/")?
                .rsplit_once(" b/")
                .map(|(_, to)| to)
        })
        .collect::<std::collections::BTreeSet<_>>();
    for f in &files {
        let path = string(&f["path"]);
        let target = path.clone();
        if paths.contains(path.as_str()) {
            nav = nav.child(
                button("定位文件", move || review::scroll(s, &target))
                    .p_2()
                    .bg(WASH)
                    .child(label(path, 13., INK)),
            );
        } else {
            nav = nav.child(label(
                format!("{}   {}", path, string(&f["status"])),
                13.,
                INK,
            ))
        }
    }
    if files.is_empty() {
        for path in paths {
            let file = path.to_owned();
            nav = nav.child(
                button("定位文件", move || review::scroll(s, &file))
                    .p_2()
                    .bg(WASH)
                    .child(label(path.to_owned(), 13., INK)),
            );
        }
    }
    if let Some(patch) = patch {
        body.child(scroll().h(px(84.)).child(nav))
            .child(label("报告中的补丁", 12., SOFT))
            .child(
                view()
                    .flex_1()
                    .overflow_hidden()
                    .child(review::patch_view(s, patch)),
            )
    } else {
        body.child(label(
            if files.is_empty() {
                "暂无可展示的改动"
            } else {
                "已记录文件变更，暂无逐行补丁"
            },
            14.,
            SOFT,
        ))
        .child(scroll().flex_1().child(nav))
    }
}
fn content(s: Session) -> View {
    let r = s.review;
    match r.tab.get() {
        2 => changes(s),
        3 => {
            let mut line = view().gap_4();
            let events = r.events.get();
            if events.is_empty() {
                line = line.child(label("暂无动态", 14., SOFT))
            }
            for event in events {
                line = line.child(
                    view()
                        .gap_1()
                        .child(label(
                            format!(
                                "{}     {}",
                                string(&event["createdAt"]),
                                string(&event["kind"])
                            ),
                            12.,
                            SOFT,
                        ))
                        .child(label(string(&event["body"]), 14., INK)),
                );
            }
            view().flex_1().child(scroll().flex_1().child(line))
        }
        tab => {
            let text = if tab == 0 {
                s.report.get()
            } else {
                s.spec.get()
            };
            if text.is_empty() {
                return view().child(label(
                    if tab == 0 {
                        "暂无报告"
                    } else {
                        "暂无规格"
                    },
                    14.,
                    SOFT,
                ));
            }
            view().flex_1().child(
                scroll().flex_1().child(
                    text_view()
                        .markdown(move || Some(SharedString::from(text.clone())))
                        .text_size(px(14.))
                        .text_color(INK)
                        .line_height(px(22.))
                        .selectable(true),
                ),
            )
        }
    }
}
fn details(s: Session, m: V) -> View {
    let r = s.review;
    let mut tabs = row().p_1().bg(WASH).rounded(px(12.));
    for (i, name) in ["报告", "规格", "改动", "动态"].into_iter().enumerate() {
        tabs = tabs.child(
            button(name, move || r.tab.set(i))
                .flex_1()
                .py_2()
                .style_when(move || r.tab.get() == i, |v| v.bg(PAPER))
                .child(label(name, 14., INK)),
        )
    }
    view()
        .gap_4()
        .flex_1()
        .child(
            row()
                .child(chip("全部任务", move || {
                    if !r.sending.get_untracked() && !s.composing.get_untracked() {
                        r.request.set(String::new());
                        s.detail.set(V::Null);
                        r.gate.set(V::Null)
                    }
                }))
                .child(label(stage(&m), 13., SOFT)),
        )
        .child(title(name(&m)))
        .child(tabs)
        .child(dynamic(move || content(s)))
}
pub(super) fn matter(s: Session) -> View {
    let r = s.review;
    set_timeout(Duration::from_millis(30), move || {
        if s.panel.get_untracked() {
            r.back.focus()
        }
    });
    sheet()
        .w(percentage(0.38))
        .p_5()
        .gap_3()
        .child(
            row()
                .child(heading("工作现场"))
                .child(view().flex_1())
                .child(
                    chip("刷新", move || {
                        r.summary.set(String::new());
                        s.reload_matters()
                    })
                    .element_ref(&r.back),
                )
                .child(button("收起", move || panel(s)).size(px(26.)).child(icon(
                    peer_svg!("close"),
                    16.,
                    SOFT,
                ))),
        )
        .child(
            text(move || r.summary.get())
                .text_size(px(13.))
                .text_color(SOFT),
        )
        .child(dynamic(move || {
            let m = s.detail.get();
            if !m.is_null() {
                return details(s, m);
            }
            let mut list = view().gap_3();
            if s.matters.with(Vec::is_empty) {
                list = list.child(label("暂无任务书", 14., SOFT))
            }
            for m in s.matters.get() {
                let status = stage(&m);
                let title_text = name(&m);
                let color = if m["needsYou"] == true {
                    0xc79852
                } else if m["status"] == "delivered" {
                    0x49765e
                } else {
                    0x878781
                };
                list = list.child(
                    button("查看任务书", move || s.open(m.clone()))
                        .p_2()
                        .child(view().size(px(8.)).rounded_full().bg(rgb(color)))
                        .child(view().flex_1().child(title(title_text)))
                        .child(label(status, 13., SOFT)),
                );
            }
            if r.cursors.with(V::is_object) {
                list = list.child(chip("更多任务", move || s.more_matters()))
            }
            view().flex_1().child(scroll().flex_1().child(list))
        }))
}
