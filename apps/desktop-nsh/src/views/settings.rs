use super::*;
use crate::{composer::models, engines::instances, session::rows};

fn summary(key: &str, value: String) -> View {
    view()
        .flex_1()
        .gap_2()
        .p_4()
        .bg(WASH)
        .rounded(px(14.))
        .child(label(key.to_owned(), 13., SOFT))
        .child(title(value))
}
fn info(key: &str, value: &V) -> View {
    row()
        .items_start()
        .child(view().w(px(110.)).child(label(key.to_owned(), 14., SOFT)))
        .child(
            view().flex_1().child(
                text(value.as_str().unwrap_or("—").to_owned())
                    .selectable(true)
                    .text_color(INK)
                    .text_size(px(14.)),
            ),
        )
}
fn detail(s: Session, selected: V, default: String) -> impl IntoElement {
    let p = s
        .composer
        .probes
        .get()
        .into_iter()
        .find(|p| p["instanceId"] == selected["instanceId"])
        .unwrap_or_default();

    let list = models(&p);
    let mut body = view()
        .gap(px(19.))
        .child(heading(string(&selected["displayName"])))
        .child(
            row()
                .child(summary("全局默认引擎", default))
                .child(summary(
                    "认证方式",
                    match selected["authMode"].as_str() {
                        Some("byos") => "原生账户".into(),
                        Some("builtin_provider") => "内置渠道".into(),
                        Some("peer_gateway") => "Peer 网关".into(),
                        _ => "—".into(),
                    },
                ))
                .child(summary(
                    "可用模型",
                    if list.is_empty() {
                        "暂无清单".into()
                    } else {
                        format!("{} 个", list.len())
                    },
                )),
        )
        .child(title("模型与思考强度"));
    if list.is_empty() {
        body = body.child(label("当前实例未返回模型清单", 14., SOFT))
    }
    for m in list {
        let levels = rows(&m["reasoningEffortLevels"])
            .iter()
            .map(|v| picker::effort_name(&string(v)))
            .collect::<Vec<_>>();
        body = body.child(
            view()
                .gap_2()
                .child(title(string(&m["label"])))
                .child(label(
                    if levels.is_empty() {
                        "未提供思考强度".into()
                    } else {
                        levels.join("     /     ")
                    },
                    14.,
                    SOFT,
                )),
        );
    }
    let binary = p["installationPath"]
        .as_str()
        .or(selected["binaryPath"].as_str())
        .map(V::from)
        .unwrap_or_default();
    body = body
        .child(view().h(px(6.)))
        .child(title("实例信息"))
        .child(info("执行协议", &p["protocol"]))
        .child(info("版本", &p["version"]))
        .child(info("可执行文件", &binary))
        .child(info(
            "准入状态",
            &if p["admitted"] == true {
                V::from("可用")
            } else {
                p["admissionCode"].clone()
            },
        ))
        .child(info(
            "空闲释放",
            &V::from(format!("{} 分钟", selected["idleReleaseMinutes"])),
        ));
    scroll().flex_1().child(body)
}
pub(super) fn settings(s: Session) -> View {
    let e = s.engines;
    let query = signal(String::new());
    let group = signal(0);
    let menu = signal(false);
    let trigger = element_ref();
    let mut segmented = row()
        .role(AccessibilityRole::Group)
        .label("按引擎来源筛选")
        .p_1()
        .bg(WASH)
        .rounded(px(12.));
    for (i, t) in ["全部", "内置", "外部"].into_iter().enumerate() {
        segmented = segmented.child(
            button(t, move || {
                group.set(i);
                menu.set(false)
            })
            .px_3()
            .py_2()
            .style_when(move || group.get() == i, |v| v.bg(PAPER))
            .child(label(t, 14., INK)),
        );
    }
    view()
        .flex_1()
        .p_6()
        .gap(px(24.))
        .on_key_down(move |k: &KeyEvent| {
            if k.key.as_str() == "Escape" && menu.get_untracked() {
                menu.set(false);
                trigger.focus()
            }
        })
        .child(
            row()
                .child(heading("执行引擎"))
                .child(view().flex_1())
                .child(
                    text(move || e.status.get())
                        .text_color(SOFT)
                        .text_size(px(13.)),
                )
                .child(chip("重新检测", move || {
                    menu.set(false);
                    e.refresh()
                }))
                .child(
                    button("更多操作", move || menu.update(|v| *v = !*v))
                        .element_ref(&trigger)
                        .p_2()
                        .child(title("···")),
                ),
        )
        .child(
            row().child(segmented).child(view().flex_1()).child(
                view().w(px(250.)).p_3().rounded(px(12.)).bg(WASH).child(
                    input()
                        .focus_within(keyboard_ring)
                        .placeholder("搜索执行引擎")
                        .placeholder_color(|| color(SOFT))
                        .text_color(INK)
                        .caret_color(|| color(INK))
                        .on_change(move |t: &str| {
                            query.set(t.into());
                            menu.set(false)
                        }),
                ),
            ),
        )
        .child(dynamic(move || {
            let snapshot = e.snapshot.get();
            let all = instances(&snapshot);
            let default = all
                .iter()
                .find(|v| v["instanceId"] == snapshot["defaultInstanceId"])
                .map(|v| string(&v["displayName"]))
                .unwrap_or_else(|| "—".into());
            let visible = all
                .iter()
                .filter(|v| {
                    (group.get() == 0 || (v["builtin"] == true) == (group.get() == 1))
                        && string(&v["displayName"])
                            .to_lowercase()
                            .contains(&query.get().to_lowercase())
                })
                .collect::<Vec<_>>();
            let Some(&sel) = visible
                .iter()
                .find(|v| v["instanceId"] == e.selected.get())
                .or(visible.first())
            else {
                return view().child(label("没有匹配的本机实例", 14., SOFT));
            };
            let mut nav = view().gap_2();
            for v in visible {
                let id = string(&v["instanceId"]);
                let kind = match v["manifestId"].as_str() {
                    Some("claude_code") => "claude_code",
                    Some("codex") => "codex",
                    _ => "acp",
                };
                let binding = serde_json::json!({"kind":kind,"manifestId":v["manifestId"]});
                let mark = if v["builtin"] == true {
                    peer_svg!("peer")
                } else {
                    runtime_marks::mark(&binding).unwrap_or(peer_svg!("terminal"))
                };
                let mut b = button("查看实例", move || {
                    e.selected.set(id.clone());
                    menu.set(false)
                })
                .justify_start()
                .p_3()
                .child(icon(mark, 20., INK))
                .child(title(string(&v["displayName"])));
                if v == sel {
                    b = b.bg(WASH)
                }
                if v["enabled"] == false {
                    b = b.child(label("已停用", 12., SOFT))
                }
                nav = nav.child(b);
            }
            let mut body = row()
                .items_start()
                .gap(px(30.))
                .flex_1()
                .child(scroll().w(px(235.)).child(nav))
                .child(detail(s, sel.clone(), default));
            if menu.get() {
                let mut options = sheet().absolute().right_0().top_0().p_3().gap_1();
                let configured = rows(&snapshot["instances"]).contains(sel);
                let admitted = s.composer.probes.with(|ps| {
                    ps.iter()
                        .any(|p| p["instanceId"] == sel["instanceId"] && p["admitted"] == true)
                });
                let add = |name, action| {
                    let id = string(&sel["instanceId"]);
                    chip(name, move || {
                        menu.set(false);
                        trigger.focus();
                        e.change(&id, action)
                    })
                };
                if configured && admitted && sel["instanceId"] != snapshot["defaultInstanceId"] {
                    options = options.child(add("设为全局默认引擎", "default"))
                }
                if !configured {
                    options = options.child(add("添加到本机实例", "add"));
                } else if sel["builtin"] != true {
                    options = options.child(add(
                        if sel["enabled"] == true {
                            "停用实例"
                        } else {
                            "启用实例"
                        },
                        "toggle",
                    ))
                }
                let next = match sel["idleReleaseMinutes"].as_u64() {
                    Some(30) => "60 分钟后释放",
                    Some(60) => "120 分钟后释放",
                    _ => "30 分钟后释放",
                };
                if configured {
                    options = options.child(add(next, "idle"));
                }
                body = body.child(options);
            }
            body
        }))
}
