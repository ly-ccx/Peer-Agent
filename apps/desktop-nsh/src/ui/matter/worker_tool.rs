use super::*;
use crate::ui::{
    icons::{PeerIconName as Icon, peer_icon},
    theme::FONT_STACK_MONO,
};
use nsh_core::{element::scroll, geometry::px};
use serde_json::Value;

fn summary(s: &Value) -> String {
    let tool = s["tool"].as_str().unwrap_or_default();
    let a = &s["args"];
    let name = s["displayName"]
        .as_str()
        .filter(|x| !x.is_empty())
        .unwrap_or(tool);
    let arg = ["command", "path", "pattern", "query", "action", "summary"]
        .iter()
        .find_map(|k| a[*k].as_str())
        .unwrap_or("");
    let label = format!("{name}  {arg}");
    safe(&label, 160)
}
fn safe(s: &str, n: usize) -> String {
    let l = s.to_ascii_lowercase();
    if [
        "authorization",
        "token",
        "password",
        "secret",
        "api_key",
        "api-key",
        "sk-",
        "bearer ",
        "private key",
    ]
    .iter()
    .any(|k| l.contains(k))
    {
        return "含敏感信息，已隐藏".into();
    }
    s.chars().take(n).collect()
}
pub(super) fn tool(theme: Signal<FrostTheme>, s: &Value, running: bool) -> View {
    let p = theme.get().palette();
    let title = summary(s);
    let output = s["result"]
        .as_str()
        .map(|v| safe(v, 16384))
        .unwrap_or_default();
    let failed = s["failed"] == true || s["result"]["failed"] == true;
    let (icon, color) = if failed {
        (Icon::Warning, p.state_danger)
    } else if output.is_empty() && !running {
        (Icon::Warning, p.state_warn)
    } else if output.is_empty() {
        (Icon::Loader, p.state_info)
    } else {
        (Icon::FileText, p.graphite_soft)
    };
    let open = signal(s["captureOpen"] == true && crate::ui::surface_effects::capture());
    let duration = s["durationMs"]
        .as_u64()
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_default();
    view()
        .flex_col()
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(10.))
                .hover(move |v| v.bg(p.control_hover))
                .cursor_pointer()
                .label(title.clone())
                .on_press(move || open.update(|v| *v = !*v))
                .child(peer_icon(Icon::Terminal, 14., p.graphite_soft))
                .child(
                    view().flex_1().min_w_0().child(
                        text(title)
                            .truncate()
                            .font_family(FONT_STACK_MONO)
                            .text_size(px(12.))
                            .text_color(p.graphite_base),
                    ),
                )
                .child(
                    text(duration)
                        .text_size(px(11.))
                        .text_color(p.graphite_mute),
                )
                .child(peer_icon(icon, 14., color))
                .child(dynamic(move || {
                    peer_icon(
                        if open.get() {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        12.,
                        p.graphite_soft,
                    )
                })),
        )
        .child(dynamic(move || {
            if open.get() {
                view()
                    .rounded(px(10.))
                    .bg(p.paper_sunken)
                    .max_h(px(200.))
                    .child(
                        scroll().max_h(px(200.)).child(
                            view().px(px(12.)).py(px(8.)).child(
                                text(if output.is_empty() {
                                    "尚未收到结果".into()
                                } else {
                                    output.clone()
                                })
                                .font_family(FONT_STACK_MONO)
                                .text_size(px(11.))
                                .text_color(p.graphite_base),
                            ),
                        ),
                    )
            } else {
                view()
            }
        }))
}
#[test]
fn tool_summary_never_dumps_all_arguments() {
    let s = serde_json::json!({"tool":"read_file","args":{"path":"src/main.rs","secret":"ignore"}});
    assert_eq!(summary(&s), "read_file  src/main.rs");
}
