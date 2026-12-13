use super::*;
use serde_json::json;

fn content(id: usize) -> String {
    match id % 5 {
        0 => format!("消息 {id}   已同步本地工作区。"),
        1 => format!(
            "### 第 {id} 轮验收\n\n- 保持用户的滚动位置\n- 记录重连后的会话状态\n\n切换工作区时保留未完成的输入。"
        ),
        2 => format!(
            "**消息 {id}**\n\n| 模块 | 状态 |\n| --- | --- |\n| 对话 | 已同步 |\n| 交付 | 待确认 |"
        ),
        3 => format!(
            "消息 {id}\n\n```rust\n{}```",
            (0..30)
                .map(|i| format!("let value_{i} = {id};\n"))
                .collect::<String>()
        ),
        _ => format!("任务 {id}   工作区变更审核"),
    }
}
pub(super) fn history(s: Session) -> impl IntoElement {
    let r = s.review;
    // NSH virtualizes the list. Build markdown only for requested positions.
    let render = move |at: Position| {
        dynamic(move || {
            let id = at.index() + r.first.get();
            let message = content(id);
            let item = view().px_6().py_3();
            if id % 5 == 4 {
                let card = view()
                    .gap_3()
                    .rounded(px(14.))
                    .bg(WASH)
                    .p_4()
                    .child(title(message))
                    .child(label("已提交交付报告，等待审核", 14., SOFT));
                return item.child(card);
            }
            item.child(
                text_view()
                    .markdown(Some(SharedString::from(message)))
                    .text_color(INK)
                    .text_size(px(15.))
                    .line_height(px(22.)),
            )
        })
    };
    nsh_core::element::list(move||10000-r.first.get(),render)
        .key_at(move|i|i+r.first.get())
        .estimated_item_size(px(200.)).initial_scroll_at_end()
        .on_scroll(move|e:&nsh_core::element::ScrollEvent|{
            r.offset.set(e.offset.y.0);
            println!("{}",json!({"offset":e.offset.y.0,"height":e.content_size.height.0,"viewport":e.size.height.0}));
        }).element_ref(&s.lab_list).flex_1()
}
pub(super) fn position(s: Session, cmd: String) {
    let r = s.review;
    spawn(async move {
        if let Some(pos) = s.lab_list.measure_scroll_position().await {
            let id = r.first.get() + pos.index as usize;
            println!(
                "{}",
                json!({"position":cmd,"id":id,"within":pos.offset.0,"offset":r.offset.get_untracked()})
            );
            if cmd == "save" || cmd == "prepend" {
                r.saved.set(pos.offset.0);
                r.anchor.set(id);
                if cmd == "prepend" {
                    r.first.set(0);
                    timer(Duration::from_millis(20)).await;
                    restore(s);
                    println!("restore issued");
                }
            }
        }
    });
}
pub(super) fn restore(s: Session) {
    let r = s.review;
    s.lab_list.scroll_to_index(
        r.anchor
            .get_untracked()
            .saturating_sub(r.first.get_untracked()) as u32,
        percentage(0.),
        px(-r.saved.get_untracked()),
        false,
    )
}
#[test]
fn mixed_messages() {
    assert_eq!(content(3).matches("let value").count(), 30);
    assert!(content(2).contains("| --- |"));
}
