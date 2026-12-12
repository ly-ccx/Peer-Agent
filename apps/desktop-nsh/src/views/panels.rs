use super::*;
use nsh_base::{SliderValue, slider, switch};
use nsh_core::element::{Painter, canvas};
const GREEN: AdaptiveColor = tone(0x346853, 0xa5d1b4);

fn bars(active: Signal<bool>, wide: bool) -> View {
    let step = if wide { 36. } else { 26. };
    let scale = if wide { 2.5 } else { 1. };
    let h = 115. * scale;
    view()
        .gap_2()
        .child(
            canvas(move || {
                let mut p = Painter::new();
                let values = [
                    32, 61, 42, 86, 92, 63, 51, 48, 73, 99, 64, 47, 66, 83, 57, 64, 79, 56, 108,
                    92, 72,
                ];
                for (i, v) in values.iter().enumerate() {
                    let value = if active.get() { values[20 - i] } else { *v } as f32 * scale;
                    p = p
                        .fill_color(color(if i % 7 == 4 { INK } else { GREEN }))
                        .fill_rect(px(i as f32 * step), px(h - value), px(step - 7.), px(value));
                }
                p
            })
            .h(px(h))
            .w(px(step * 21.)),
        )
        .child(
            row()
                .child(label("第 1 天", 12., SOFT))
                .child(view().flex_1())
                .child(label("第 21 天", 12., SOFT)),
        )
}
pub(super) fn chart(s: Session) -> View {
    let active = signal(false);
    view()
        .p(px(42.))
        .gap(px(26.))
        .child(heading("每日活动"))
        .child(label("受限 Canvas   /   21 天实验数据", 15., SOFT))
        .child(
            row()
                .child(title(format!(
                    "已连接 {} 个运行时清单项",
                    s.review.manifests.with(Vec::len)
                )))
                .child(view().flex_1())
                .child(chip("切换时间顺序", move || {
                    active.update(|v| *v = !*v)
                })),
        )
        .child(
            view()
                .p_6()
                .bg(WASH)
                .rounded(px(18.))
                .child(bars(active, true)),
        )
        .child(label(
            "仅绘制数值序列，模板不接受脚本、外部链接或本机文件。",
            14.,
            SOFT,
        ))
}
pub(super) fn usage(s: Session) -> View {
    use nsh_core::{keyboard::KeyCapture, keymap::Keystroke};
    let stops = [element_ref(), element_ref(), element_ref(), element_ref()];
    let index = signal(0usize);
    let stop = move |v: View, i: usize| {
        v.element_ref(&stops[i]).on_focus(move || {
            index.set(i);
            println!("usage focus {i}");
        })
    };
    spawn(async move {
        timer(Duration::from_millis(20)).await;
        if s.review.usage.get_untracked() {
            stops[0].focus();
        }
    });
    let close = move || {
        s.review.usage.set(false);
        s.review.trigger.focus();
    };
    let active = signal(false);
    let retry = signal(false);
    let mut nav = view()
        .w(px(185.))
        .p_5()
        .gap(px(16.))
        .bg(WASH)
        .child(heading("额度与用量"))
        .child(stop(chip("用量总览", move || active.set(false)), 0))
        .child(stop(chip("每日活动", move || active.set(true)), 1))
        .child(view().flex_1())
        .child(label("本机演示数据", 13., SOFT));
    nav = nav.child(stop(chip("关闭", close), 2));
    let mut body = view()
        .flex_1()
        .p_6()
        .gap(px(16.))
        .child(
            row()
                .child(title("本月总账"))
                .child(view().flex_1())
                .child(label("分币种统计", 13., SOFT)),
        )
        .child(
            row()
                .child(heading("USD   42.80"))
                .child(view().w(px(40.)))
                .child(heading("CNY   186.00")),
        );
    for (channel, value) in [("OpenAI", 62), ("DeepSeek", 37), ("Anthropic", 84)] {
        body = body.child(
            view()
                .bg(WASH)
                .p_3()
                .rounded(px(12.))
                .gap_2()
                .child(
                    row()
                        .child(title(channel))
                        .child(view().flex_1())
                        .child(label(format!("{value}% 已用"), 13., SOFT)),
                )
                .child(
                    view().bg(LINE).h(px(7.)).rounded_full().child(
                        view()
                            .bg(GREEN)
                            .h(px(7.))
                            .w(percentage(value as f32 / 100.))
                            .rounded_full(),
                    ),
                ),
        );
    }
    body = body
        .child(
            row()
                .child(title("本地渠道"))
                .child(
                    text(move || {
                        if retry.get() {
                            "仍未连接"
                        } else {
                            "离线"
                        }
                    })
                    .text_color(SOFT),
                )
                .child(view().flex_1())
                .child(stop(chip("重试", move || retry.set(true)), 3)),
        )
        .child(title("每日活动"))
        .child(bars(active, false));
    view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .bg(rgba(0x0a0a104a))
        .capture_keys(KeyCapture::keys(["tab", "shift+tab", "escape"].map(|v| {
            Keystroke::parse_with(v, cfg!(target_os = "macos")).unwrap()
        })))
        .on_key_down(move |e: &KeyEvent| match e.key.as_str() {
            "Escape" => close(),
            "Tab" => {
                stops[(index.get_untracked() + if e.modifiers.shift { 3 } else { 1 }) % 4].focus()
            }
            _ => {}
        })
        .child(
            sheet()
                .overflow_hidden()
                .flex_row()
                .w(px(830.))
                .h(px(660.))
                .child(nav)
                .child(body),
        )
}
pub(super) fn settings(s: Session) -> View {
    let query = signal(String::new());
    let enabled = signal(true);
    let group = signal(0);
    let limit = signal(4.);
    let mut segmented = row().p_1().bg(WASH).rounded(px(12.));
    for (i, t) in ["全部", "内置", "外部"].iter().enumerate() {
        segmented = segmented.child(
            button(t, move || group.set(i))
                .px_3()
                .py_2()
                .style_when(move || group.get() == i, |v| v.bg(PAPER))
                .child(label(*t, 14., INK)),
        );
    }
    view()
        .p_6()
        .gap(px(22.))
        .child(heading("设置   /   执行引擎"))
        .child(label(
            "运行时清单来自本机 Core。参数仅在当前预览中生效。",
            14.,
            SOFT,
        ))
        .child(
            row().child(segmented).child(view().flex_1()).child(
                view().rounded(px(12.)).w(px(260.)).p_3().bg(WASH).child(
                    input()
                        .focus_within(keyboard_ring)
                        .placeholder("搜索执行引擎")
                        .placeholder_color(|| color(SOFT))
                        .text_color(INK)
                        .caret_color(|| color(INK))
                        .on_change(move |t: &str| query.set(t.into())),
                ),
            ),
        )
        .child(dynamic(move || {
            let mut col = view().gap(px(12.));
            for (i, name) in s.engines.get().iter().enumerate() {
                if (group.get() == 1 && i > 0)
                    || (group.get() == 2 && i == 0)
                    || !name.to_lowercase().contains(&query.get().to_lowercase())
                {
                    continue;
                }
                col = col.child(
                    row()
                        .rounded(px(14.))
                        .bg(WASH)
                        .p_4()
                        .child(icon(peer_svg!("terminal"), 19., INK))
                        .child(title(name.clone()))
                        .child(view().flex_1())
                        .child(label(if i == 0 { "已连接" } else { "仅预览" }, 14., SOFT)),
                );
            }
            col
        }))
        .child(
            row()
                .child(title("自动选择可用引擎"))
                .child(view().flex_1())
                .child(
                    switch()
                        .focus_visible(keyboard_ring)
                        .checked(move || enabled.get())
                        .on_change(move |v: &bool| enabled.set(*v))
                        .track_style(|v| {
                            v.w(px(42.))
                                .h(px(24.))
                                .rounded_full()
                                .p(px(3.))
                                .bg(SOFT)
                                .flex_row()
                                .checked(|v| v.justify_end().bg(GREEN))
                        })
                        .thumb_style(|v| v.size(px(18.)).rounded_full().bg(PAPER)),
                ),
        )
        .child(
            row()
                .child(title("并发上限"))
                .child(view().flex_1())
                .child(
                    slider()
                        .focus_visible(keyboard_ring)
                        .min(1.)
                        .max(8.)
                        .step(1.)
                        .default_value(SliderValue::Single(4.))
                        .track_style(|v| v.w(px(230.)).h(px(25.)).justify_center())
                        .indicator_style(|v| v.h(px(5.)).bg(LINE))
                        .range_style(|v| v.bg(GREEN))
                        .thumb_style(|v| v.size(px(16.)).rounded_full().bg(INK))
                        .on_change(move |v: &SliderValue| {
                            if let SliderValue::Single(x) = v {
                                limit.set(*x)
                            }
                        }),
                )
                .child(text(move || format!("{:.0}", limit.get())).text_color(INK)),
        )
}
