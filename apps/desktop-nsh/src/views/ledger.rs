use super::*;
use crate::{
    session::rows,
    usage::{Ledger, amounts, requests},
};
use nsh_core::{
    element::{Painter, canvas},
    keyboard::KeyCapture,
    keymap::Keystroke,
};
const GREEN: AdaptiveColor = tone(0x346853, 0xa5d1b4);

fn quota(list: Vec<V>) -> View {
    let mut body = view().gap_3();
    if list.is_empty() {
        return body.child(label("暂无渠道额度数据", 14., SOFT));
    }
    for c in list {
        let name = string(&c["channelId"]);
        let windows = rows(&c["windows"]);
        if windows.is_empty() {
            body = body.child(label(format!("{name}    额度暂不可用"), 13., SOFT))
        }
        for w in windows {
            let cycle = w["label"].as_str().or(w["kind"].as_str()).unwrap_or("—");
            let raw = w["resetsAt"].as_str().unwrap_or("—");
            let reset = if raw.ends_with('Z') && raw.as_bytes().get(10) == Some(&b'T') {
                raw.get(..16)
                    .map(|utc| format!("{} UTC", utc.replace('T', " ")))
                    .unwrap_or_else(|| raw.into())
            } else {
                raw.to_owned()
            };
            let state = match c["freshness"].as_str() {
                Some("fresh") => "已更新",
                Some("stale") => "上次记录",
                _ => "待确认",
            };
            let used = w["usedPercent"]
                .as_f64()
                .filter(|_| w["available"] != false);
            let mut line = view().gap_2().child(
                row()
                    .child(title(format!("{name}   {cycle}")))
                    .child(label(state, 12., SOFT))
                    .child(view().flex_1())
                    .child(label(format!("重置  {reset}"), 12., SOFT))
                    .child(title(
                        used.map(|u| format!("{u:.0}%"))
                            .unwrap_or_else(|| "—".into()),
                    )),
            );
            if let Some(n) = used {
                line = line.child(
                    view().bg(LINE).h(px(7.)).rounded_full().child(
                        view()
                            .bg(GREEN)
                            .h(px(7.))
                            .w(percentage(n.clamp(0., 100.) as f32 / 100.))
                            .rounded_full(),
                    ),
                )
            }
            body = body.child(line)
        }
    }
    body
}
fn activity(l: Ledger, data: &V) -> View {
    let days = rows(&data["daily"]);
    let mut body = view().gap_3().child(
        row()
            .child(title("每日活动"))
            .child(view().flex_1())
            .child(label("近 21 天    /    Token", 13., SOFT)),
    );
    let Some(last) = days.last() else {
        return body.child(label("暂无每日记录", 14., SOFT));
    };
    let day = days
        .iter()
        .find(|v| v["date"] == l.day.get())
        .unwrap_or(last);
    let max = days
        .iter()
        .filter_map(|v| v["totalTokens"].as_u64())
        .max()
        .unwrap_or_default()
        .max(1);
    let mut chart = view().flex_row();
    for d in &days {
        let date = string(&d["date"]);
        let active = d["date"] == day["date"];
        let h = d["totalTokens"].as_u64().unwrap_or_default() as f32 / max as f32 * 104.;
        chart = chart.child(
            button("查看当日用量", move || l.select(date.clone()))
                .w(px(26.))
                .h(px(110.))
                .child(
                    canvas(move || {
                        Painter::new()
                            .fill_color(color(if active { INK } else { GREEN }))
                            .fill_rect(px(0.), px(105. - h), px(18.), px(h))
                    })
                    .w(px(18.))
                    .h(px(110.)),
                ),
        )
    }
    let mut line = row()
        .child(title(string(&day["date"])))
        .child(view().flex_1())
        .child(label(
            format!(
                "{} Token      {} 次请求",
                day["totalTokens"],
                requests(data, &day["date"])
            ),
            14.,
            INK,
        ));
    if day["missingPrices"].as_u64().unwrap_or_default() > 0 {
        line = line.child(label("部分待确认", 13., SOFT))
    }
    body = body
        .child(chart)
        .child(
            row()
                .child(label(string(&days[0]["date"]), 12., SOFT))
                .child(view().flex_1())
                .child(label(string(&last["date"]), 12., SOFT)),
        )
        .child(line);
    if l.activity.get() {
        body = body.child(costs(day))
    }
    body
}
fn costs(t: &V) -> View {
    let mut panel = view().gap_2();
    let api = amounts(&t["apiActualByCurrency"]);
    let mut line = row().flex_wrap().gap_6();
    for amount in &api {
        line = line.child(heading(amount.clone()))
    }
    if api.is_empty() {
        line = line.child(title("API 费用    —"))
    }
    panel = panel.child(line);
    for amount in amounts(&t["subscriptionEquivalentByCurrency"]) {
        panel = panel.child(label(format!("订阅制参考     {amount}"), 14., SOFT))
    }
    if let Some(n) = t["missingPrices"].as_u64().filter(|n| *n > 0) {
        panel = panel.child(label(format!("{n} 项计费待确认"), 13., SOFT))
    }
    panel
}
pub(super) fn usage(s: Session) -> View {
    let l = s.ledger;
    l.refresh(false);
    let stops: [ElementRef; 5] = std::array::from_fn(|_| element_ref());
    let index = signal(0usize);
    let stop = move |v: View, i: usize| {
        v.element_ref(&stops[i]).on_focus(move || {
            index.set(i);
            println!("usage focus {i}")
        })
    };
    set_timeout(Duration::from_millis(30), move || {
        if s.review.usage.get_untracked() {
            stops[0].focus()
        }
    });
    let close = move || {
        l.cancel_refresh();
        s.review.usage.set(false);
        s.review.trigger.focus()
    };
    let nav = view()
        .w(px(185.))
        .p_5()
        .gap_4()
        .bg(WASH)
        .child(heading("额度与用量"))
        .child(stop(
            chip("用量总览", move || l.activity.set(false))
                .style_when(move || !l.activity.get(), |v| v.bg(PAPER)),
            0,
        ))
        .child(stop(
            chip("每日活动", move || l.activity.set(true))
                .style_when(move || l.activity.get(), |v| v.bg(PAPER)),
            1,
        ))
        .child(view().flex_1())
        .child(label("本机订阅日志", 13., SOFT))
        .child(stop(
            button("订阅日志", move || l.toggle_logs()).p_2().child(
                text(move || {
                    if l.logs.get() {
                        "停止读取"
                    } else {
                        "读取本机日志"
                    }
                })
                .text_size(px(14.))
                .text_color(INK),
            ),
            2,
        ))
        .child(stop(chip("重试", move || l.refresh(true)), 3))
        .child(stop(chip("关闭", close), 4));
    let body = scroll().flex_1().p_6().child(dynamic(move || {
        let data = l.data.get();
        if !data["daily"].is_array() || data["l1"]["status"] == "unavailable" {
            return view().child(title(if data.is_null() {
                "正在读取账本…"
            } else {
                "账本暂不可用，请重试"
            }));
        }
        let mut content = view().gap_4();
        if !l.activity.get() {
            content = content
                .child(
                    row()
                        .child(title("近 30 天账本"))
                        .child(view().flex_1())
                        .child(label("按原币种统计", 13., SOFT)),
                )
                .child(costs(&data["activity"]["totals"]));
            if data["l1"]["status"] != "observed" {
                content = content.child(label("本机账本可能不完整", 13., SOFT))
            }
            content = content
                .child(title("渠道额度   /   已用"))
                .child(scroll().h(px(158.)).child(quota(l.quotas.get())));
        }
        content.child(activity(l, &data)).child(
            row()
                .child(label("本机请求缓存命中率", 13., SOFT))
                .child(title(
                    l.cache
                        .get()
                        .map(|n| format!("{:.1}%", 100. * n))
                        .unwrap_or_else(|| "—".into()),
                )),
        )
    }));
    view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .bg(rgba(0x0a0a104a))
        .capture_keys(KeyCapture::keys(
            ["tab", "shift+tab", "escape", "left", "right"]
                .map(|v| Keystroke::parse_with(v, cfg!(target_os = "macos")).unwrap()),
        ))
        .on_key_down(move |e: &KeyEvent| match e.key.as_str() {
            "Escape" => close(),
            "Tab" => {
                stops[(index.get_untracked() + if e.modifiers.shift { 4 } else { 1 }) % 5].focus()
            }
            "ArrowLeft" | "ArrowRight" => {
                let days = rows(&l.data.get_untracked()["daily"]);
                if !days.is_empty() {
                    let last = days.len() - 1;
                    let at = days
                        .iter()
                        .position(|v| v["date"] == l.day.get_untracked())
                        .unwrap_or(last);
                    let next = if e.key.as_str() == "ArrowLeft" {
                        at.saturating_sub(1)
                    } else {
                        (at + 1).min(last)
                    };
                    l.select(string(&days[next]["date"]))
                }
            }
            _ => {}
        })
        .child(
            sheet()
                .role(AccessibilityRole::Group)
                .label("额度与用量")
                .overflow_hidden()
                .flex_row()
                .w(px(830.))
                .h(px(660.))
                .child(nav)
                .child(body),
        )
}
