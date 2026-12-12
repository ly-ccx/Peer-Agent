use crate::session::{Session, string};
use nsh_base::{MarkdownOptions, TextViewCodeAction, input, text_view};
use nsh_core::{
    element::{FileDropEvent, ImageSrc, KeyEvent, View},
    platform::Appearance,
    prelude::*,
};
use serde_json::Value as V;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

static COMMAND: Mutex<Option<String>> = Mutex::new(None);
static READY: AtomicBool = AtomicBool::new(false);
pub fn command(s: String) {
    COMMAND.lock().unwrap().replace(s);
}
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
fn tick(s: Session) {
    s.poll();
    if s.ready.get_untracked() && !s.engines.get_untracked().is_empty() {
        READY.store(true, Ordering::Release)
    }
    if let Some(cmd) = COMMAND.lock().unwrap().take() {
        match cmd.as_str() {
            "theme" => theme(s),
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
    }
}
const fn tone(a: u32, b: u32) -> AdaptiveColor {
    AdaptiveColor {
        light: rgb(a).to_hsla(),
        dark: rgb(b).to_hsla(),
    }
}
const INK: AdaptiveColor = tone(0x282825, 0xf2f1ee);
const SOFT: AdaptiveColor = tone(0x73736e, 0xaaa9a5);
const PAPER: AdaptiveColor = tone(0xffffff, 0x222224);
const WASH: AdaptiveColor = tone(0xf3f3f0, 0x303033);
const LINE: AdaptiveColor = tone(0xe5e5df, 0x3e3e41);

macro_rules! asset {
    ($name:literal) => {
        include_str!(concat!("../assets/", $name, ".svg"))
    };
}
fn cat(profile: &V, size: f32) -> View {
    let svg = match profile["avatar"]["shape"].as_str() {
        Some("circle") => asset!("circle"),
        Some("diamond") => asset!("diamond"),
        Some("triangle") => asset!("triangle"),
        Some("pill") => asset!("pill"),
        Some("hex") => asset!("hex"),
        Some("arch") => asset!("arch"),
        Some("star") => asset!("star"),
        _ => asset!("square"),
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
        .role(AccessibilityRole::Button)
        .label(label)
        .hover(|s| s.bg(WASH))
        .focus_visible(|s| s.bg(LINE))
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
                        .label(name.clone())
                        .style_when(active, |i| i.bg(WASH))
                        .hover(|i| i.bg(WASH))
                        .focus_visible(|i| i.bg(LINE))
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
                                    asset!("sun")
                                } else {
                                    asset!("moon")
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
        .child(
            row().child(title("工作现场")).child(view().flex_1()).child(
                button("收起", move || panel(s)).size(px(26.)).child(icon(
                    asset!("close"),
                    16.,
                    SOFT,
                )),
            ),
        )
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
                        .role(AccessibilityRole::Button)
                        .label(name.clone())
                        .on_press(move || s.open(m.clone()))
                        .child(view().size(px(8.)).rounded_full().bg(rgb(0xc79852)))
                        .child(view().flex_1().child(title(name)))
                        .child(label(status, 12., SOFT))
                        .child(icon(asset!("chevronDown"), 14., SOFT)),
                );
                if open {
                    for (file, content) in [("spec.md", s.spec), ("report.md", s.report)] {
                        col = col
                            .child(
                                row()
                                    .child(icon(asset!("fileText"), 15., SOFT))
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
                    .child(icon(asset!("close"), 14., INK))
            },
        ))
        .child(
            input()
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
                        .child(icon(asset!("terminal"), 16., SOFT))
                        .child(
                            text(move || {
                                s.engines
                                    .with(|v| v.get(s.engine.get()).cloned().unwrap_or_default())
                            })
                            .text_size(px(13.))
                            .text_color(INK),
                        )
                        .child(icon(asset!("chevronDown"), 13., SOFT)),
                )
                .child(view().flex_1())
                .child(
                    button("发送", move || s.send())
                        .size(px(34.))
                        .rounded_full()
                        .bg(INK)
                        .child(icon(asset!("arrowUp"), 20., PAPER)),
                ),
        )
}
#[component]
pub fn Peer() -> impl IntoElement {
    let s = Session::new();
    set_interval(Duration::from_millis(16), move || tick(s));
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
                .child(icon(asset!("listPanel"), 18., INK))
                .child(label("工作现场", 13., INK)),
        );
    let transcript = when(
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
    .otherwise(move || conversation(s));
    let status = when(
        move || !s.status.get().is_empty(),
        move || text(move || s.status.get()).px_6().py_2().text_color(SOFT),
    );
    let center = sheet()
        .flex_1()
        .child(top)
        .child(transcript)
        .child(approval(s))
        .child(status)
        .child(composer(s));
    view()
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
}
