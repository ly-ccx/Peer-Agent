use super::*;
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
