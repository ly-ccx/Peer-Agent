use super::*;
use crate::{composer::models, session::rows};

pub(super) fn effort_name(s: &str) -> String {
    match s {
        "off" => "关闭",
        "low" => "低",
        "default" => "默认",
        "medium" => "中",
        "high" => "高",
        "xhigh" => "极高",
        "max" => "最高",
        _ => s,
    }
    .into()
}
fn name(s: Session, p: &V) -> String {
    s.review
        .manifests
        .with(|all| {
            all.iter()
                .find(|m| m["id"] == p["manifestId"])
                .map(|m| string(&m["displayName"]))
        })
        .unwrap_or_else(|| string(&p["instanceId"]))
}
pub(super) fn toggle(s: Session) -> View {
    let c = s.composer;
    button("执行引擎", move || c.picker.update(|v| *v = !*v))
        .p_1()
        .child(icon(peer_svg!("terminal"), 16., SOFT))
        .child(
            text(move || {
                let selected = c.selected();
                let runtime = selected.as_ref().map(|p| name(s, p)).unwrap_or_else(|| {
                    if c.runtime.get().is_empty() {
                        "跟随会话".into()
                    } else {
                        c.runtime.get()
                    }
                });
                [runtime, c.model.get(), effort_name(&c.effort.get())]
                    .into_iter()
                    .filter(|a| !a.is_empty())
                    .collect::<Vec<_>>()
                    .join("   ·   ")
            })
            .text_size(px(13.))
            .text_color(INK),
        )
        .child(icon(peer_svg!("chevronDown"), 13., SOFT))
}
pub(super) fn panel(s: Session) -> impl IntoElement {
    let c = s.composer;
    dynamic(move || {
        if !c.picker.get() {
            return None;
        }
        let mut left = view().gap_1().child(label("执行引擎", 12., SOFT));
        let mut right = view().gap_1().child(label("可用模型", 12., SOFT));
        let mut levels = row().pt_2().child(label("思考力度", 13., SOFT));
        let probes = c.probes.get();
        for p in &probes {
            let active = c.runtime.get() == p["instanceId"];
            let label_name = name(s, p);
            let available = models(p);
            if p["admitted"] != true || available.is_empty() {
                left = left.child(label(format!("{label_name}   暂不可用"), 13., SOFT));
                continue;
            }
            let probe = p.clone();
            left = left.child(
                button("选择引擎", move || {
                    s.choose_model(&probe, &available[0])
                })
                .justify_start()
                .p_2()
                .bg(if active {
                    PAPER
                } else {
                    tone(0xeaeae6, 0x39393c)
                })
                .child(icon(peer_svg!("terminal"), 16., SOFT))
                .child(title(label_name)),
            );
        }
        if let Some(p) = c
            .selected()
            .or_else(|| probes.iter().find(|p| p["admitted"] == true).cloned())
        {
            for m in models(&p) {
                let active = c.model.get() == m["id"] && c.runtime.get() == p["instanceId"];
                if active {
                    for v in rows(&m["reasoningEffortLevels"]) {
                        let key = string(&v);
                        let selected = c.effort.get() == key;
                        let title = effort_name(&key);
                        levels = levels.child(
                            button("选择思考力度", move || {
                                c.effort.set(key.clone());
                                s.persist();
                            })
                            .px_3()
                            .py_2()
                            .bg(if selected { INK } else { WASH })
                            .child(label(
                                title,
                                13.,
                                if selected { PAPER } else { INK },
                            )),
                        );
                    }
                }
                let model = string(&m["label"]);
                let probe = p.clone();
                right = right.child(
                    button("选择模型", move || s.choose_model(&probe, &m))
                        .p_2()
                        .justify_start()
                        .bg(if active {
                            PAPER
                        } else {
                            tone(0xeaeae6, 0x39393c)
                        })
                        .child(title(model)),
                );
            }
        } else {
            right = right.child(label("暂无可用模型", 13., SOFT))
        }
        Some(
            sheet()
                .bg(tone(0xeaeae6, 0x39393c))
                .absolute()
                .bottom(if c.files.with(Vec::is_empty) {
                    px(152.)
                } else {
                    px(180.)
                })
                .left(px(28.))
                .p_4()
                .gap_3()
                .w(px(498.))
                .child(
                    view()
                        .flex_row()
                        .gap_4()
                        .child(scroll().h(px(94.)).flex_1().child(left))
                        .child(scroll().h(px(94.)).flex_1().child(right)),
                )
                .child(
                    levels
                        .child(view().flex_1())
                        .child(chip("完成", move || c.picker.set(false))),
                ),
        )
    })
}
pub(super) fn files(s: Session) -> impl IntoElement {
    dynamic(move || {
        let mut chips = row().flex_wrap();
        for path in s.composer.files.get() {
            let name = path.rsplit(['/', '\\']).next().unwrap_or("").to_owned();
            chips = chips.child(
                button("移除附件", move || {
                    s.composer.files.update(|v| v.retain(|p| p != &path));
                    s.persist();
                })
                .p_1()
                .bg(PAPER)
                .child(icon(peer_svg!("fileText"), 15., SOFT))
                .child(label(name, 13., INK))
                .child(icon(peer_svg!("close"), 13., SOFT)),
            )
        }
        chips
    })
}
pub(super) fn pick(s: Session) {
    if !std::env::args().any(|a| a == "--interactive") {
        return;
    }
    let epoch = s.timeline.epoch.get_untracked();
    spawn(async move {
        match pick_paths(nsh_core::file_dialog::OpenDialog::files().multiple(true)).await {
            Ok(Some(paths)) if epoch == s.timeline.epoch.get_untracked() => {
                for path in paths {
                    if let Some(path) = path.to_str() {
                        s.add_file(path.into())
                    }
                }
            }
            Err(_) => s.status.set("无法打开文件选择器".into()),
            _ => {}
        }
    });
}
