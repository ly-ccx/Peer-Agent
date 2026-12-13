use crate::session::{Session, rows, string};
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
    s.persist();
    set_color_scheme(if dark {
        Appearance::Dark
    } else {
        Appearance::Light
    });
}
fn panel(s: Session) {
    if s.composing.get_untracked() {
        return;
    }
    s.panel.update(|on| *on = !*on);
    if s.panel.get_untracked() {
        s.review.page.set(String::new());
        s.reload_matters()
    } else {
        s.review.work_trigger.focus()
    }
}
pub fn root() -> nsh_core::element::Root {
    let mut policy = serde_json::json!({});
    if !std::env::args().any(|arg| arg == "--no-web") {
        policy["webview"] = serde_json::json!({"hosts":[]});
    }
    if crate::core_rpc::interactive() {
        policy["picker"] = V::Bool(true)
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
            "settings" => s.review.page.set(cmd),
            "diff" | "web" | "gate" | "canvas" if std::env::args().any(|a| a == "--lab") => {
                s.review.page.set(cmd)
            }
            "home" => s.review.page.set(String::new()),
            "usage-logs" => s.ledger.toggle_logs(),
            "usage-retry" => s.ledger.refresh(true),
            "probe" => s.engines.refresh(),
            _ if cmd.starts_with("engine ") => {
                if let Some((action, id)) = cmd[7..].split_once(' ') {
                    s.engines.change(id, action)
                }
            }
            _ if cmd.starts_with("day ") => s.ledger.select(cmd[4..].into()),
            "usage" => s.review.usage.update(|v| *v = !*v),
            "ask" if std::env::args().any(|a| a == "--lab") => s.ask(),
            "answer" => s.answer(false),
            "race" if std::env::args().any(|a| a == "--lab") => s.answer(true),
            "merge_to_base_branch"
            | "mark_already_landed"
            | "publish_branch_for_pr"
            | "merge_now"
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
            "variable" if std::env::args().any(|a| a == "--lab") => {
                s.review.usage.set(false);
                s.review.page.set(cmd);
                println!("history state committed");
            }
            "up" => s
                .lab_list
                .scroll_to_index(12, percentage(0.), px(-9.), false),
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
            "latest" if s.review.page.get_untracked() == "variable" => {
                s.lab_list.scroll_to_end(true)
            }
            "latest" => s.latest(true),
            "picker" => s.composer.picker.update(|p| *p = !*p),
            "stop" => s.stop_response(),
            "allow" => s.decide("allow_once"),
            "previous" => s.list.scroll_to_index(1, percentage(0.), px(-9.), false),
            "state" => {
                spawn(async move {
                    let pos = s.list.measure_scroll_position().await;
                    let message_id = s.messages.with_untracked(|ms| {
                        pos.as_ref()
                            .and_then(|p| ms.get(p.index as usize))
                            .map(|m| m["id"].clone())
                    });
                    let c = s.composer;
                    println!(
                        "{}",
                        serde_json::json!({
                            "snapshot":s.bot_id(),"shared":s.shared.get_untracked(),
                            "directory":s.bots.with_untracked(|items|items.iter().map(|p|p["workspaceId"].clone()).collect::<Vec<_>>()),
                            "messageIds":s.messages.with_untracked(|ms|ms.iter().map(|m|m["id"].clone()).collect::<Vec<_>>()),"messageId":message_id,"offsetPt":pos.map(|p|p.offset.0),
                            "draft":s.draft.get_untracked(),"files":c.files.get_untracked(),
                            "fresh":s.timeline.fresh.get_untracked(),"pinned":s.timeline.anchor.with_untracked(|a|a.pinned_to_bottom),
                            "waiting":s.waiting.get_untracked(),"dark":s.dark.get_untracked(),
                            "queued":c.queued.with_untracked(Vec::len),"pending":c.operations.with_untracked(Vec::len),
                            "effort":c.effort.get_untracked(),"status":s.status.get_untracked(),"rows":s.messages.with_untracked(Vec::len)
                        })
                    )
                });
            }
            _ if cmd.starts_with("draft ") => {
                s.draft.set(cmd[6..].replace("\\n", "\n"));
                s.persist();
            }
            "attach" => s.add_file(format!(
                "{}/studio/sample.png",
                std::env::var("HOME").unwrap()
            )),
            "model" => {
                if let Some(p) = s.composer.selected()
                    && let Some(m) = crate::composer::models(&p).first()
                {
                    s.choose_model(&p, m)
                }
            }

            _ if cmd.starts_with("down-") => {
                if let Ok(i) = cmd[5..].parse() {
                    s.lab_list.scroll_to_index(i, percentage(0.), px(0.), false)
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
            "refresh-work" => s.reload_matters(),
            "report" => s.review.tab.set(0),
            "spec" => s.review.tab.set(1),
            "changes" => s.review.tab.set(2),
            "events" => s.review.tab.set(3),
            _ if cmd.starts_with("pick ") => {
                if let Some((q, v)) = cmd[5..].split_once(' ') {
                    s.pick(q, v)
                }
            }
            _ if cmd.starts_with("multi ") => s.multi(&cmd[6..]),
            _ if cmd.starts_with("reply ") => {
                if let Some((q, v)) = cmd[6..].split_once(' ') {
                    s.edit_gate(|d| d.questions.entry(q.into()).or_default().text = v.into())
                }
            }
            _ if cmd.starts_with("notes ") => s.edit_gate(|d| d.notes = cmd[6..].into()),
            "work-state" => {
                let r = s.review;
                println!(
                    "{}",
                    serde_json::json!({"work":s.panel.get_untracked(),"gate":r.gate.get_untracked()["gateId"],"questions":rows(&r.gate.get_untracked()["questions"]).len(),"draftCount":r.draft.get_untracked().questions.len(),"matchingDraft":s.gate_matches_store(),"reply":r.reply.get_untracked(),"diff":r.changes.get_untracked()["filesChanged"],"events":r.events.with_untracked(Vec::len),"report":s.report.with_untracked(String::len),"spec":s.spec.with_untracked(String::len)})
                )
            }
            "ledger-state" => {
                let l = s.ledger;
                let d = l.data.get_untracked();
                println!(
                    "{}",
                    serde_json::json!({"ledger":d["activity"]["totals"],"selectedRequests":crate::usage::requests(&d,&V::from(l.day.get_untracked())),"selectedDay":l.day.get_untracked(),"days":d["daily"],"cache":l.cache.get_untracked(),"windows":l.quotas.get_untracked().iter().flat_map(|v|rows(&v["windows"])).collect::<Vec<_>>()})
                )
            }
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
            "reject" => s.decide("deny"),
            "stale" => s.probe_stale(),
            "list" if std::env::args().any(|a| a == "--lab") => s.stress.set(true),
            "end" => s
                .lab_list
                .scroll_to_index(9999, percentage(1.), px(0.), false),
            "back" => s
                .lab_list
                .scroll_to_index(401, percentage(0.), px(0.), false),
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
mod decision;
mod history;
mod ledger;
mod panels;
mod picker;
mod review;
mod runtime_marks;
mod settings;
mod web;
mod work;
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
        .child(scroll().flex_1().child(dynamic(move || {
            let mut col = view().gap(px(5.));
            for p in s.bots.get() {
                let global = p["kind"] == "global";
                let name = string(&p["displayName"]);
                let ws = p["workspaceId"].clone();
                let mut avatar = view().size(px(36.)).child(cat(&p, 36.));
                let state = &p["state"];
                let badge = &p["activeRuntimeBinding"];
                if let Some(mark) = runtime_marks::mark(badge) {
                    let color = match badge["kind"].as_str() {
                        Some("claude_code") => tone(0xffe2ce, 0x593823),
                        Some("codex") => tone(0xc5f1dc, 0x234739),
                        _ => tone(0xebe2fc, 0x493a66),
                    };
                    avatar = avatar.child(
                        view()
                            .absolute()
                            .right(px(-3.))
                            .top(px(-3.))
                            .size(px(16.))
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(color)
                            .child(icon(mark, 12., INK)),
                    );
                }
                let dot = if state["needsYou"].as_u64().unwrap_or(0) > 0 {
                    0xc78e42
                } else if state["running"].as_u64().unwrap_or(0) > 0 {
                    0x659c7c
                } else {
                    0xb6b6ae
                };
                avatar = avatar.child(
                    view()
                        .absolute()
                        .right(px(-1.))
                        .bottom(px(-1.))
                        .size(px(9.))
                        .rounded_full()
                        .bg(rgb(dot)),
                );
                let unread = state["unread"].as_u64().unwrap_or(0);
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
                        .child(label(
                            if unread > 0 {
                                unread.to_string()
                            } else {
                                String::new()
                            },
                            12.,
                            SOFT,
                        )),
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
        })))
        .child(
            row()
                .p_2()
                .child(view().size(px(7.)).rounded_full().bg(rgb(0x659c7c)))
                .child(
                    text(move || {
                        if s.shared.get() {
                            "本机 Core（共享）"
                        } else {
                            "本机 Core"
                        }
                    })
                    .text_size(px(13.))
                    .text_color(SOFT),
                )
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
                if m.is_none() && !s.composer.approval.get().is_null() {
                    return view();
                }
                let live = m.is_none();
                let summary = m
                    .as_ref()
                    .map(|v| v["meta"]["turnActionSummary"].clone())
                    .unwrap_or_default();
                let expanded = signal(false);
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
                    .child(when(
                        {
                            let show = summary.is_object();
                            move || show
                        },
                        {
                            let description = format!(
                                "工具调用 {} 次，写入 {} 个文件",
                                summary["toolStepCount"].as_u64().unwrap_or(0),
                                crate::session::rows(&summary["writtenFiles"]).len()
                            );
                            move || {
                                row()
                                    .child(chip("过程摘要", move || {
                                        expanded.update(|v| *v = !*v)
                                    }))
                                    .child(when(move || expanded.get(), {
                                        let d = description.clone();
                                        move || label(d.clone(), 13., SOFT)
                                    }))
                            }
                        },
                    ))
            }))
        },
    )
    .flex_1()
    .estimated_item_size(px(130.))
    .key_at(move |i| {
        s.messages.with(|m| {
            m.get(i)
                .map(|v| string(&v["id"]))
                .unwrap_or_else(|| "live".into())
        })
    })
    .follow_end(px(48.))
    .on_scroll(move |e: &nsh_core::element::ScrollEvent| s.scrolled(e))
    .element_ref(&s.list)
}
fn approval(s: Session) -> impl IntoElement {
    dynamic(move || {
        let c = s.composer.approval.get();
        if c.is_null() {
            return None;
        }
        let always = crate::session::rows(&c["allowedDecisions"])
            .iter()
            .any(|d| d == "allow_always")
            && !c["policyRevision"].is_null();
        let details = serde_json::from_str::<V>(&string(&c["approvalReview"])).unwrap_or_default();
        let args = &details["arguments"];
        let tool = match c["content"].as_str() {
            Some("local.file.write") => "写入文件".into(),
            Some("local.file.read") => "读取文件".into(),
            _ => string(&c["content"]).replace('_', " "),
        };
        let description = if let Some(path) = args["path"].as_str() {
            let mut d = format!("目标    {path}");
            if let Some(content) = args["content"].as_str() {
                d.push_str(&format!("    内容    {content}"))
            }
            d
        } else if args.is_object() {
            format!("参数    {args}")
        } else {
            s.target.get()
        };
        let risk = if c["content"] == "local.file.write" {
            "将创建或覆盖本地文件，请核对路径和内容。"
        } else {
            "工具将获得本地访问权限，请核对操作范围。"
        };
        let mut bar = row()
            .mx(px(22.))
            .mb_2()
            .p_4()
            .bg(WASH)
            .rounded(px(16.))
            .child(
                view()
                    .flex_1()
                    .gap_1()
                    .child(title(format!("需要你的批准    {tool}")))
                    .child(label(
                        description.chars().take(260).collect::<String>(),
                        13.,
                        SOFT,
                    ))
                    .child(label(risk, 13., SOFT)),
            );
        for (choice, name) in [
            ("deny", "拒绝"),
            ("allow_always", "始终允许"),
            ("allow_once", "允许一次"),
        ] {
            if choice == "allow_once"
                && c["allowedDecisions"]
                    .as_array()
                    .is_some_and(|choices| !choices.iter().any(|v| v == "allow_once"))
            {
                continue;
            }
            if choice == "allow_always" && !always {
                bar = bar.child(label("始终允许（不可用）", 13., SOFT));
                continue;
            }
            let primary = choice == "allow_once";
            bar = bar.child(
                button(name, move || s.decide(choice))
                    .px_3()
                    .py_2()
                    .bg(if primary { INK } else { PAPER })
                    .child(label(name, 14., if primary { PAPER } else { INK })),
            )
        }
        Some(bar)
    })
}
fn composer(s: Session) -> View {
    view()
        .mx(px(22.))
        .mb(px(20.))
        .p(px(14.))
        .bg(WASH)
        .rounded(px(16.))
        .gap(px(9.))
        .on_file_drop(move |e: &FileDropEvent| s.drop_files(&e.uris))
        .child(picker::files(s))
        .child(
            input()
                .label("给 Peer 发消息")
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
                .on_change(move |v: &str| {
                    s.draft.set(v.to_owned());
                    s.persist();
                })
                .on_composition_change(move |c: &Composition| {
                    println!("{}", serde_json::json!({"composing":c.composing}));
                    s.composing.set(c.composing)
                })
                .on_submit(move |_: &str| s.send()),
        )
        .child(
            row()
                .child(
                    button("添加附件", move || picker::pick(s))
                        .p_1()
                        .child(icon(peer_svg!("attachment"), 18., INK)),
                )
                .child(picker::toggle(s))
                .child(view().flex_1())
                .child(dynamic(move || {
                    if s.waiting.get() {
                        button("停止", move || s.stop_response())
                            .size(px(34.))
                            .rounded_full()
                            .bg(INK)
                            .child(icon(peer_svg!("stop"), 20., PAPER))
                    } else {
                        button("发送", move || s.send())
                            .size(px(34.))
                            .rounded_full()
                            .bg(INK)
                            .child(icon(peer_svg!("arrowUp"), 20., PAPER))
                    }
                })),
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
    if s.dark.get_untracked() {
        set_color_scheme(Appearance::Dark)
    }
    let mount = element_ref();

    spawn(async move {
        #[cfg(not(target_os = "macos"))]
        let mut reported = false;
        while let Ok(w) = BUS.1.recv().await {
            dispatch(s, w);
            if s.ready.get_untracked() && !s.review.manifests.get_untracked().is_empty() {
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
                .element_ref(&s.review.work_trigger)
                .p_2()
                .child(icon(peer_svg!("listPanel"), 18., INK))
                .child(label("工作现场", 13., INK)),
        );
    let mut top = top;
    if std::env::args().any(|a| a == "--lab") {
        for (name, page) in [
            ("对话", ""),
            ("交付", "diff"),
            ("图表", "canvas"),
            ("仪表盘", "web"),
        ] {
            top = top.child(chip(name, move || s.review.page.set(page.into())));
        }
    } else {
        top = top.child(chip("对话", move || s.review.page.set(String::new())));
    }
    let top = top
        .child(chip("设置", move || {
            s.panel.set(false);
            s.review.page.set("settings".into())
        }))
        .child(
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
            .element_ref(&s.lab_list)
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
                "" if s.panel.get() && s.review.gate.with(V::is_object) => decision::decision(s),
                "settings" => settings::settings(s),
                "canvas" => panels::chart(s),
                "web" if !s.review.usage.get() => web::dashboard(s),
                "web" => view().flex_1(),
                "gate" => decision::decision(s),
                "diff" => review::delivery(s),
                "variable" => view().flex_1().child(history::history(s)),
                _ => view()
                    .flex_1()
                    .child(view().h(px(20.)).items_center().child(dynamic(move || {
                        let t = s.timeline;
                        if t.loading.get() {
                            Some(label("正在读取历史…", 12., SOFT))
                        } else if t.cursor.get().is_empty() && s.messages.with(|m| !m.is_empty()) {
                            Some(label("已到最早消息", 12., SOFT))
                        } else {
                            None
                        }
                    })))
                    .child(view().flex_1().child(transcript()).child(when(
                        move || s.timeline.fresh.get(),
                        move || {
                            sheet()
                                .absolute()
                                .right(px(24.))
                                .bottom(px(12.))
                                .child(chip("有新回复 · 回到底部", move || s.latest(true)))
                        },
                    )))
                    .child(dynamic(move || {
                        if s.card.with(|v| v["handoff"].is_object()) {
                            Some(view().mx(px(22.)).mb_2().child(review::handoff_card(s)))
                        } else {
                            None
                        }
                    }))
                    .child(dynamic(move || {
                        s.composer.queued.get().last().map(|p| {
                            view().mx_6().p_2().child(label(
                                format!(
                                    "已进入队列    {}",
                                    string(&p["text"]).chars().take(96).collect::<String>()
                                ),
                                13.,
                                SOFT,
                            ))
                        })
                    }))
                    .child(approval(s))
                    .child(status())
                    .child(composer(s))
                    .child(picker::panel(s)),
            }));
    view()
        .element_ref(&mount)
        .flex_1()
        .flex_row()
        .p(px(12.))
        .gap(px(12.))
        .bg(tone(0xecece8, 0x141415).opacity(0.9))
        .on_key_down(move |e: &KeyEvent| {
            if (e.modifiers.cmd && e.key.as_str() == "b" && !e.repeat)
                || (e.key.as_str() == "Escape"
                    && s.panel.get_untracked()
                    && !s.review.usage.get_untracked())
            {
                panel(s)
            }
        })
        .child(sidebar(s))
        .child(center)
        .child(when(move || s.panel.get(), move || work::matter(s)))
        .child(when(
            move || s.review.usage.get(),
            move || {
                if crate::core_rpc::mock_mode() {
                    panels::usage(s)
                } else {
                    ledger::usage(s)
                }
            },
        ))
}
