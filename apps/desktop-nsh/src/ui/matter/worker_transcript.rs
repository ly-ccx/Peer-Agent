use super::*;
use crate::ui::{
    icons::{PeerIconName as Icon, peer_icon},
    theme::FONT_STACK_MONO,
};
use nsh_core::geometry::px;
use serde_json::Value;
fn identity(m: &Value) -> &'static str {
    let id = m["id"].as_str().unwrap_or_default();
    let explicit = m["senderRole"] == "user";
    match m["role"].as_str() {
        Some("assistant") => "assistant",
        Some("user")
            if m["senderKind"] == "task_brief"
                || (!explicit
                    && (id.starts_with("brief-")
                        || m["content"]
                            .as_str()
                            .unwrap_or_default()
                            .starts_with("Delegated Task:"))) =>
        {
            "brief"
        }
        Some("user")
            if m["senderRole"] == "parent_bot"
                || m["senderKind"] == "parent_steer"
                || (m["senderRole"].is_null() && id.starts_with("agent-answer-")) =>
        {
            "steer"
        }
        Some("user") => "user",
        _ => "system",
    }
}
pub(super) fn row(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    m: &Value,
    model: &str,
    epoch: u64,
    brand: &(String, Option<String>),
) -> View {
    let p = theme.get().palette();
    let role = identity(m);
    let content = m["content"].as_str().unwrap_or_default().to_owned();
    let label = match role {
        "brief" => format!("Bot · 派发任务    第 {} 轮", epoch + 1),
        "steer" => "Bot · 补充指引".into(),
        "user" => "你".into(),
        "assistant" if !model.is_empty() => format!("子 Agent（{model}）"),
        "assistant" => "子 Agent".into(),
        _ => "系统记录".into(),
    };
    let mut body = view().w_full().min_w_0().flex_col().gap(px(6.));
    let title = text(label)
        .font_family(FONT_STACK_MONO)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.graphite_soft);
    if role != "assistant" {
        let open = signal(false);
        let accent = match role {
            "brief" => p.state_info,
            "steer" => p.state_info.opacity(0.55),
            _ => p.graphite_soft,
        };
        body = body
            .rounded(px(16.))
            .border_1()
            .border_color(p.hairline)
            .bg(if role == "user" {
                p.paper_base
            } else {
                p.paper_sunken
            })
            .px(px(16.))
            .py(px(10.));
        if role == "brief" {
            let short = content
                .lines()
                .filter(|s| !s.trim().is_empty())
                .take(4)
                .collect::<Vec<_>>()
                .join("\n");
            body = body
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .label("展开任务书")
                        .on_press(move || open.update(|v| *v = !*v))
                        .child(title)
                        .child(dynamic(move || {
                            peer_icon(
                                if open.get() {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                12.,
                                p.graphite_soft,
                            )
                        })),
                )
                .child(dynamic(move || {
                    super::prose(theme, strings, if open.get() { &content } else { &short })
                }));
        } else {
            body = body
                .child(title)
                .child(super::prose(theme, strings, &content));
        }
        return view().w_full().relative().child(body).child(
            view()
                .absolute()
                .left(px(0.))
                .top(px(12.))
                .bottom(px(12.))
                .w(px(3.))
                .rounded(px(2.))
                .bg(accent),
        );
    }
    body = body.child(title);
    let parts = m["segments"].as_array().cloned().unwrap_or_default();
    let last = parts.iter().rposition(|v| {
        v["type"] == "text" && v["content"].as_str().is_some_and(|s| !s.trim().is_empty())
    });
    let running = m["live"] == true;
    let count = parts.iter().filter(|s| s["type"] == "tool-call").count();
    let issues = parts
        .iter()
        .filter(|s| s["type"] == "tool-call" && (s["failed"] == true || s["result"].is_null()))
        .count();
    let collapsed = !running && count > 0 && (last.is_some() || !content.is_empty());
    let open = signal(!collapsed);
    if collapsed {
        body = body.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .label("查看执行过程")
                .on_press(move || open.update(|x| *x = !*x))
                .child(
                    text(if issues > 0 {
                        format!("{count} 步 · {issues} 处待核对")
                    } else {
                        format!("{count} 个执行步骤")
                    })
                    .text_size(px(12.))
                    .text_color(if issues > 0 {
                        p.state_warn
                    } else {
                        p.graphite_soft
                    }),
                )
                .child(peer_icon(Icon::ChevronDown, 12., p.graphite_soft)),
        );
    }
    let brand = brand.clone();
    body = body.child(dynamic(move || {
        let mut col = view().w_full().flex_col().gap(px(4.));
        for (i, seg) in parts.iter().enumerate() {
            if !open.get() && last != Some(i) {
                continue;
            }
            let v = seg["content"].as_str().unwrap_or_default();
            col = match seg["type"].as_str() {
                Some("tool-call") => col.child(super::worker_tool::tool(theme, seg, running)),
                Some("thinking") => col.child(
                    view()
                        .flex_row()
                        .gap(px(6.))
                        .items_center()
                        .child(if running {
                            crate::ui::icons::executor_brand_icon(
                                &brand.0,
                                brand.1.as_deref(),
                                14.,
                                theme.get().is_dark(),
                            )
                        } else {
                            peer_icon(Icon::Brain, 14., p.graphite_soft)
                        })
                        .child(
                            text(format!(
                                "{}  {v}",
                                if running {
                                    "正在思考…"
                                } else {
                                    "思考记录"
                                }
                            ))
                            .text_size(px(12.))
                            .text_color(p.graphite_soft),
                        ),
                ),
                Some("text") if !v.trim().is_empty() => col.child(super::prose(theme, strings, v)),
                _ => col,
            };
        }
        if last.is_none() && !content.trim().is_empty() {
            col = col.child(super::prose(theme, strings, &content));
        }
        col
    }));
    if m["interrupted"] == true || m["streamFailure"].is_object() {
        body = body.child(text("执行中断，请核对结果").text_color(p.state_warn));
    }
    body
}
#[test]
fn identities_use_only_the_worker_record() {
    for (role, kind, id, name) in [
        ("assistant", "", "a", "assistant"),
        ("user", "task_brief", "b", "brief"),
        ("user", "parent_steer", "c", "steer"),
        ("user", "", "d", "user"),
    ] {
        assert_eq!(
            identity(&serde_json::json!({"role":role,"senderKind":kind,"id":id})),
            name
        );
    }
}
