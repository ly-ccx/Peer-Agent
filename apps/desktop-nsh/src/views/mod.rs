use crate::session::{Session, string};
use nsh_base::{MarkdownOptions, TextViewCodeAction, input, text_view};
use nsh_core::{
    element::{FileDropEvent, ImageSrc, KeyEvent, View},
    platform::Appearance,
    prelude::*,
};
use serde_json::Value as V;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::core_rpc::{BUS, Wake};
#[cfg(target_os = "macos")]
static READY: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
pub fn command(s: String) {
    if BUS.0.try_send(Wake::Command(s)).is_err() {
        eprintln!("command Overloaded");
    }
}
#[cfg(target_os = "macos")]
pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}
fn theme(s: Session) {
    let dark = !s.dark.get_untracked();
    s.dark.set(dark);
    set_color_scheme(if dark {
        Appearance::Dark
    } else {
        Appearance::Light
    });
}
fn panel(s: Session) {
    s.panel.update(|on| *on = !*on)
}
pub fn root() -> nsh_core::element::Root {
    let mut policy = serde_json::json!({});
    if !std::env::args().any(|arg| arg == "--no-web") {
        policy["webview"] = serde_json::json!({"hosts":[]});
    }
    if !cfg!(target_os = "macos") {
        policy["windows"] = serde_json::json!({"max":1,"kinds":["normal"],"levels":["normal"]});
    }
    if cfg!(windows) && (crate::core_rpc::smoke() || std::env::args().any(|arg| arg == "--lab")) {
        policy["application"] = V::Bool(true);
    }
    nsh_core::element::Root::of::<Peer>().capabilities_json(&policy.to_string())
}
fn dispatch(s: Session, w: Wake) {
    if let Wake::Command(cmd) = w {
        match cmd.as_str() {
            "theme" => theme(s),
            #[cfg(target_os = "linux")]
            "quit" => crate::platform::finish_smoke(),
            #[cfg(windows)]
            "quit" => nsh_core::element::desktop::quit(),
            "focus-editor" => s.review.editor.focus(),
            "inspect-editor" => println!(
                "{}",
                serde_json::json!({"draft":s.draft.get_untracked(),"marked":s.composing.get_untracked()})
            ),
            "task" => s.inspect_task(),
            "diff" | "settings" | "canvas" | "web" | "gate" => s.review.page.set(cmd),
            "home" => s.review.page.set(String::new()),
            "usage" => s.review.usage.update(|v| *v = !*v),
            "ask" => s.ask(),
            "answer" => s.answer(false),
            "race" => s.answer(true),
            "merge_now"
            | "recheck_target"
            | "discard_changes"
            | "handle_manually"
            | "resolve_conflict_in_task"
            | "defer" => s.handoff(&cmd),
            "index.rs" | "ui.rs" | "legacy.rs" | "middle" => review::scroll(s, &cmd),
            "external" | "local-file" | "verify-page" | "web-attacks" => web::probe(s, &cmd),
            "toggle" => s
                .review
                .web
                .inject_java_script("document.getElementById('toggle').click()"),
            "variable" => {
                s.review.usage.set(false);
                s.review.page.set(cmd);
                println!("history state committed");
            }
            "up" => s.list.scroll_to_index(12, percentage(0.), px(-9.), false),
            "prepend" | "save" | "inspect-position" => history::position(s, cmd),
            "restore" => history::restore(s),
            "away" | "return" => {
                if let Some(p) = s.bots.get_untracked().into_iter().find(|v| {
                    v["displayName"]
                        == if cmd == "away" {
                            "设计手册"
                        } else {
                            "Peer Desktop"
                        }
                }) {
                    s.select(p)
                }
            }
            "latest" => s.list.scroll_to_end(true),
            _ if cmd.starts_with("down-") => {
                if let Ok(i) = cmd[5..].parse() {
                    s.list.scroll_to_index(i, percentage(0.), px(0.), false)
                }
            }
            "ping" => crate::session::heartbeat(),
            "disconnect" => {
                crate::session::call("core.shutdown", serde_json::json!({"shutdownDaemon":true}))
            }
            "saturate" => {
                for _ in 0..384 {
                    crate::session::call("project.bot.listApprovals", s.scope())
                }
                crate::session::heartbeat();
                crate::session::call(
                    "project.bot.cancelSession",
                    serde_json::json!({"workspaceId":s.scope()["workspaceId"],"sessionId":"nonexistent-stage0"}),
                );
            }
            "hold-write" => {
                s.probe_stale();
                println!("queued stale write");
            }
            "burst" => {
                for _ in 0..48 {
                    crate::session::call("core.ping", serde_json::json!({}));
                }
            }
            "panel" => panel(s),
            "chat" => {
                s.draft.set("帮我整理一下原生桌面端的验收清单。".into());
                s.send()
            }
            "drop" => {
                s.drop_files(&[format!(
                    "file://{}/studio/sample.png",
                    std::env::var("HOME").unwrap()
                )]);
                s.draft.set("验证临时图片".into());
                s.send()
            }
            "compose-submit" => s.send(),
            "review" => {
                s.draft.set("请检查文件，并保存本地验收记录。".into());
                s.send()
            }
            "reject" => s.decide(false),
            "stale" => s.probe_stale(),
            "list" => s.stress.set(true),
            "end" => s.list.scroll_to_index(9999, percentage(1.), px(0.), false),
            "back" => s.list.scroll_to_index(401, percentage(0.), px(0.), false),
            _ => {}
        }
    } else {
        s.receive(w)
    }
}
use crate::theme::*;
macro_rules! peer_svg {
    ($name:literal) => {
        include_str!(concat!("../../assets/", $name, ".svg"))
    };
}
mod history;
mod panels;
mod review;
mod web;
fn heading(t: impl Into<SharedString>) -> impl IntoElement {
    text(t.into())
        .text_color(INK)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(22.))
}
fn chip(t: &'static str, press: impl Fn() + 'static) -> View {
    button(t, press)
        .bg(WASH)
        .px_3()
        .py_2()
        .child(label(t, 13., INK))
}
fn cat(profile: &V, size: f32) -> View {
    let svg = match profile["avatar"]["shape"].as_str() {
        Some("circle") => peer_svg!("circle"),
        Some("diamond") => peer_svg!("diamond"),
        Some("triangle") => peer_svg!("triangle"),
        Some("pill") => peer_svg!("pill"),
        Some("hex") => peer_svg!("hex"),
        Some("arch") => peer_svg!("arch"),
        Some("star") => peer_svg!("star"),
        _ => peer_svg!("square"),
    };
    let bg = match profile["avatar"]["color"].as_str() {
        Some("#6474e5") => tone(0xdfe8ff, 0x243150),
        Some("#f36d63") => tone(0xffe3df, 0x482826),
        Some("#f4ad45") => tone(0xfff0d6, 0x45341e),
        Some("#61b68c") => tone(0xdcf4e7, 0x1f3b2e),
        Some("#a884e5") => tone(0xece2ff, 0x34274b),
        Some("#e774ad") => tone(0xffe0ee, 0x462535),
        Some("#55bac7") => tone(0xdcf3f6, 0x1f373b),
        _ => tone(0xecebe7, 0x30302e),
    };
    view()
        .size(px(size))
        .rounded(px(size * 0.32))
        .overflow_hidden()
        .bg(bg)
        .child(
            image(move || {
                let glow = if dark() { "0.08" } else { "0.42" };
                ImageSrc::svg_markup(
                    &svg.replace(
                        "bot-avatar-backdrop\"",
                        "bot-avatar-backdrop\" fill=\"none\"",
                    )
                    .replace(
                        "bot-avatar-glow\"",
                        &format!("bot-avatar-glow\" opacity=\"{glow}\""),
                    ),
                )
            })
            .size(px(size))
            .rounded(px(size * 0.32)),
        )
}
fn icon(svg: &str, size: f32, color: AdaptiveColor) -> impl IntoElement {
    image(ImageSrc::svg_markup(
        &svg.replace("currentColor", "#000000"),
    ))
    .size(px(size))
    .tint_color(color)
}
fn sheet() -> View {
    view().bg(PAPER).rounded(px(18.)).shadow([BoxShadow {
        offset_y: px(3.),
        blur: px(12.),
        color: rgba(0x00000012).to_packed(),
        ..Default::default()
    }])
}
fn row() -> View {
    view().flex_row().items_center().gap(px(10.))
}
fn button(label: &'static str, press: impl Fn() + 'static) -> View {
    row()
        .rounded(px(9.))
        .justify_center()
        .focusable(true)
        .focus_visible(keyboard_ring)
        .role(AccessibilityRole::Button)
        .label(label)
        .hover(|s| s.bg(WASH))
        .on_press(press)
}
fn label(s: impl Into<SharedString>, size: f32, color: AdaptiveColor) -> impl IntoElement {
    text(s.into()).text_size(px(size)).text_color(color)
}
fn title(s: impl Into<SharedString>) -> impl IntoElement {
    text(s.into())
        .text_size(px(15.))
        .text_color(INK)
        .font_weight(FontWeight::SEMIBOLD)
}
fn sidebar(s: Session) -> View {
    sheet()
        .w(px(226.))
        .p(px(14.))
        .pt(px(44.))
        .gap(px(10.))
        .child(dynamic(move || {
            let mut col = view().gap(px(5.));
            for p in s.bots.get() {
                let global = p["kind"] == "global";
                let name = string(&p["displayName"]);
                let ws = p["workspaceId"].clone();
                let avatar = cat(&p, 36.);
                let active = move || s.active.with(|v| v["workspaceId"] == ws);
                col = col.child(
                    row()
                        .p(px(9.))
                        .rounded(px(12.))
                        .role(AccessibilityRole::Button)
                        .focusable(true)
                        .focus_visible(keyboard_ring)
                        .label(name.clone())
                        .style_when(active, |i| i.bg(WASH))
                        .hover(|i| i.bg(WASH))
                        .on_press(move || s.select(p.clone()))
                        .child(avatar)
                        .child(view().flex_1().child(title(name)))
                        .child(view().size(px(7.)).rounded_full().bg(if global {
                            rgb(0x659c7c)
                        } else {
                            rgb(0xb6b6ae)
                        })),
                );
                if global {
                    col = col.child(
                        view()
                            .h(px(42.))
                            .justify_end()
                            .pl_2()
                            .pb_2()
                            .child(label("项目", 12., SOFT)),
                    )
                }
            }
            col
        }))
        .child(view().flex_1())
        .child(
            row()
                .p_2()
                .child(view().size(px(7.)).rounded_full().bg(rgb(0x659c7c)))
                .child(label("本机 Core", 13., SOFT))
                .child(view().flex_1())
                .child(
                    button("切换主题", move || theme(s))
                        .size(px(30.))
                        .child(dynamic(move || {
                            icon(
                                if s.dark.get() {
                                    peer_svg!("sun")
                                } else {
                                    peer_svg!("moon")
                                },
                                18.,
                                INK,
                            )
                        })),
                ),
        )
}
fn matter(s: Session) -> View {
    sheet()
        .w(px(310.))
        .p(px(22.))
        .gap(px(20.))
        .child(row().child(title("工作现场")).child(view().flex_1()).child(
            button("收起", move || panel(s)).size(px(26.)).child(icon(
                peer_svg!("close"),
                16.,
                SOFT,
            )),
        ))
        .child(dynamic(move || {
            let mut col = view().gap(px(16.));
            if s.matters.with(Vec::is_empty) {
                col = col.child(label("暂无活跃事项", 14., SOFT))
            }
            for m in s.matters.get() {
                let id = m["matterId"].clone();
                let open = s.detail.with(|d| d["matterId"] == id);
                let name = string(&m["title"]);
                let status = if m["status"] == "pending" {
                    "待开始".into()
                } else {
                    string(&m["status"])
                };
                col = col.child(
                    row()
                        .focusable(true)
                        .focus_visible(keyboard_ring)
                        .role(AccessibilityRole::Button)
                        .label(name.clone())
                        .on_press(move || s.open(m.clone()))
                        .child(view().size(px(8.)).rounded_full().bg(rgb(0xc79852)))
                        .child(view().flex_1().child(title(name)))
                        .child(label(status, 12., SOFT))
                        .child(icon(peer_svg!("chevronDown"), 14., SOFT)),
                );
                if open {
                    for (file, content) in [("spec.md", s.spec), ("report.md", s.report)] {
                        col = col
                            .child(
                                row()
                                    .child(icon(peer_svg!("fileText"), 15., SOFT))
                                    .child(label(file, 13., SOFT)),
                            )
                            .child(
                                text(move || {
                                    let v = content.get();
                                    if v.is_empty() {
                                        "尚未生成".into()
                                    } else {
                                        v
                                    }
                                })
                                .text_size(px(13.))
                                .line_height(px(22.))
                                .text_color(INK)
                                .selectable(true),
                            );
                    }
                }
            }
            col
        }))
}
fn conversation(s: Session) -> impl IntoElement {
    nsh_core::element::list(
        move || s.messages.with(Vec::len) + usize::from(s.waiting.get()),
        move |at: Position| {
            view().px(px(30.)).py(px(10.)).child(dynamic(move || {
                let m = s.messages.with(|v| v.get(at.index()).cloned());
                if let Some(ref user) = m
                    && user["role"] == "user"
                {
                    return view().items_end().child(
                        view().bg(WASH).rounded(px(15.)).px_4().py_3().child(label(
                            string(&user["content"]),
                            15.,
                            INK,
                        )),
                    );
                }
                if m.is_none() && !s.card.get().is_null() {
                    return view();
                }
                let live = m.is_none();
                let content = m.map(|m| string(&m["content"])).unwrap_or_default();
                view()
                    .gap(px(12.))
                    .child(
                        row()
                            .child(cat(&s.active.get(), 28.))
                            .child(title(string(&s.active.get()["displayName"]))),
                    )
                    .child(
                        text_view()
                            .markdown(move || {
                                Some(SharedString::from(if live {
                                    s.stream.get()
                                } else {
                                    content.clone()
                                }))
                            })
                            .options(move || MarkdownOptions {
                                streaming: live,
                                ..Default::default()
                            })
                            .selectable(true)
                            .code_block_actions(vec![
                                TextViewCodeAction::new("copy").with_label("复制代码"),
                            ])
                            .gap(px(12.))
                            .text_size(px(15.))
                            .line_height(px(23.))
                            .text_color(INK),
                    )
            }))
        },
    )
    .flex_1()
    .estimated_item_size(px(130.))
    .follow_end(px(40.))
    .element_ref(&s.list)
}
fn approval(s: Session) -> impl IntoElement {
    dynamic(move || {
        let c = s.card.get();
        if c.is_null() {
            return None;
        }
        let pause = c["handoff"].is_object();
        let mut bar = row()
            .mx(px(24.))
            .py_3()
            .border_t_1()
            .border_t_color(LINE)
            .child(
                view()
                    .flex_1()
                    .gap_1()
                    .child(title(if pause {
                        "合回已暂停"
                    } else {
                        "需要你的批准"
                    }))
                    .child(label(
                        format!("{}  {}", string(&c["content"]), s.target.get()),
                        13.,
                        SOFT,
                    )),
            );
        if !pause {
            bar = bar.child(
                button("拒绝", move || s.decide(false))
                    .px_3()
                    .py_2()
                    .child(label("拒绝", 14., INK)),
            )
        }
        Some(
            bar.child(
                button("处理卡片", move || s.decide(true))
                    .px_3()
                    .py_2()
                    .bg(INK)
                    .child(label(
                        if pause {
                            "稍后处理"
                        } else {
                            "允许一次"
                        },
                        14.,
                        PAPER,
                    )),
            ),
        )
    })
}
fn composer(s: Session) -> View {
    let menu = signal(false);
    view()
        .mx(px(22.))
        .mb(px(20.))
        .p(px(14.))
        .bg(WASH)
        .rounded(px(16.))
        .gap(px(9.))
        .on_file_drop(move |e: &FileDropEvent| s.drop_files(&e.uris))
        .child(when(
            move || s.attached.get(),
            move || {
                button("移除样图", move || s.attached.set(false))
                    .child(label("sample.png", 13., INK))
                    .child(icon(peer_svg!("close"), 14., INK))
            },
        ))
        .child(
            input()
                .element_ref(&s.review.editor)
                .focus_within(keyboard_ring)
                .multiline(true)
                .value(move || s.draft.get())
                .placeholder("给 Peer 发消息")
                .placeholder_color(|| color(SOFT))
                .text_size(px(15.))
                .text_color(INK)
                .caret_color(|| color(INK))
                .h(px(46.))
                .submit_behavior(SubmitBehavior::Submit)
                .on_change(move |v: &str| s.draft.set(v.to_owned()))
                .on_composition_change(move |c: &Composition| {
                    println!("{}", serde_json::json!({"composing":c.composing}));
                    s.composing.set(c.composing)
                })
                .on_submit(move |_: &str| s.send()),
        )
        .child(when(
            move || menu.get(),
            move || {
                dynamic(move || {
                    let mut col = view().gap_1();
                    for (i, name) in s.engines.get().into_iter().enumerate() {
                        col = col.child(
                            button("选择引擎", move || {
                                s.engine.set(i);
                                menu.set(false)
                            })
                            .justify_start()
                            .p_2()
                            .child(label(
                                if i == 0 {
                                    name
                                } else {
                                    format!("{name}   仅预览")
                                },
                                13.,
                                INK,
                            )),
                        )
                    }
                    col
                })
            },
        ))
        .child(
            row()
                .child(
                    button("执行引擎", move || menu.update(|b| *b = !*b))
                        .p_1()
                        .child(icon(peer_svg!("terminal"), 16., SOFT))
                        .child(
                            text(move || {
                                s.engines
                                    .with(|v| v.get(s.engine.get()).cloned().unwrap_or_default())
                            })
                            .text_size(px(13.))
                            .text_color(INK),
                        )
                        .child(icon(peer_svg!("chevronDown"), 13., SOFT)),
                )
                .child(view().flex_1())
                .child(
                    button("发送", move || s.send())
                        .size(px(34.))
                        .rounded_full()
                        .bg(INK)
                        .child(icon(peer_svg!("arrowUp"), 20., PAPER)),
                ),
        )
}
#[component]
pub fn Peer() -> impl IntoElement {
    // AppKit embeds this tree in the existing host. NSH v2 keeps the
    // GTK/Win32 host invisible and presents only declared windows.
    if cfg!(target_os = "macos") {
        peer_view().into_element()
    } else {
        nsh_core::element::desktop::window()
            .id("main")
            .title("Peer Desktop")
            .default_size(size(px(1280.), px(860.)))
            .content(peer_view)
            .into_element()
    }
}

fn peer_view() -> impl IntoElement {
    let s = Session::new();
    s.mount();
    let mount = element_ref();

    spawn(async move {
        #[cfg(not(target_os = "macos"))]
        let mut reported = false;
        while let Ok(w) = BUS.1.recv().await {
            dispatch(s, w);
            if s.ready.get_untracked() && !s.engines.get_untracked().is_empty() {
                #[cfg(target_os = "macos")]
                READY.store(true, Ordering::Release);
                #[cfg(not(target_os = "macos"))]
                if !reported && (crate::core_rpc::smoke() || std::env::args().any(|v| v == "--lab"))
                {
                    reported = true;
                    timer(Duration::from_millis(500)).await;
                    let layout = mount.measure().await.unwrap();
                    assert!(layout.frame.size.width.0 > 0.0);
                    println!("NSH root mounted, Core RPC ready");
                    println!(
                        "{}",
                        serde_json::json!({"ready":true,"width":layout.frame.size.width.0,"height":layout.frame.size.height.0})
                    );
                    if !crate::core_rpc::smoke() {
                        continue;
                    }
                    #[cfg(target_os = "linux")]
                    crate::platform::finish_smoke();
                    #[cfg(windows)]
                    nsh_core::element::desktop::quit();
                    return;
                }
            }
        }
    });
    let top = row()
        .px(px(24.))
        .h(px(62.))
        .child(
            text(move || s.active.with(|p| string(&p["displayName"])))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .text_color(INK),
        )
        .child(view().flex_1())
        .child(
            button("工作现场", move || panel(s))
                .p_2()
                .child(icon(peer_svg!("listPanel"), 18., INK))
                .child(label("工作现场", 13., INK)),
        );
    let mut top = top;
    for (name, page) in [
        ("对话", ""),
        ("交付", "diff"),
        ("设置", "settings"),
        ("图表", "canvas"),
        ("仪表盘", "web"),
    ] {
        top = top.child(chip(name, move || s.review.page.set(page.into())));
    }
    let top = top.child(
        chip("额度", move || s.review.usage.set(true))
            .element_ref(&s.review.trigger)
            .on_focus(|| println!("usage trigger focused")),
    );
    let transcript = move || {
        when(
            move || s.stress.get(),
            move || {
                nsh_core::element::list(10000usize, move |at: Position| {
                let line =
                    text(move || format!("消息 #{}   本地虚拟列表", at.index())).text_color(INK);
                view().h(px(38.)).px_4().child(line)
            })
            .on_scroll(|ev: &nsh_core::element::ScrollEvent| {
                let metrics =
                    serde_json::json!({"offset":ev.offset.y.0,"height":ev.content_size.height.0});
                println!("{}", metrics);
            })
            .estimated_item_size(px(38.))
            .element_ref(&s.list)
            .flex_1()
            },
        )
        .otherwise(move || conversation(s))
    };
    let status = move || {
        when(
            move || !s.status.get().is_empty(),
            move || text(move || s.status.get()).px_6().py_2().text_color(SOFT),
        )
    };
    let center =
        sheet()
            .flex_1()
            .child(top)
            .child(dynamic(move || match s.review.page.get().as_str() {
                "settings" => panels::settings(s),
                "canvas" => panels::chart(s),
                "web" if !s.review.usage.get() => web::dashboard(s),
                "web" => view().flex_1(),
                "gate" => review::decision(s),
                "diff" => review::delivery(s),
                "variable" => view().flex_1().child(history::history(s)),
                _ if s.card.with(|v| v["handoff"].is_object()) => view()
                    .flex_1()
                    .px_6()
                    .gap(px(20.))
                    .child(review::handoff_card(s))
                    .child(view().flex_1())
                    .child(status())
                    .child(composer(s)),
                _ => view()
                    .flex_1()
                    .child(transcript())
                    .child(approval(s))
                    .child(status())
                    .child(composer(s)),
            }));
    view()
        .element_ref(&mount)
        .flex_1()
        .flex_row()
        .p(px(12.))
        .gap(px(12.))
        .bg(tone(0xecece8, 0x141415).opacity(0.9))
        .on_key_down(move |e: &KeyEvent| {
            if e.modifiers.cmd && e.key.as_str() == "b" && !e.repeat {
                panel(s)
            }
        })
        .child(sidebar(s))
        .child(center)
        .child(when(move || s.panel.get(), move || matter(s)))
        .child(when(move || s.review.usage.get(), move || panels::usage(s)))
}
