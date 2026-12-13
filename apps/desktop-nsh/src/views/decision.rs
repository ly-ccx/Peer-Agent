use super::*;
use crate::session::rows;

fn reply(s: Session, q: Option<String>) -> View {
    let r = s.review;
    let read = q.clone();
    let hint = if q.is_some() {
        "自由回复"
    } else {
        "全局说明（可选）"
    };
    view().bg(WASH).rounded(px(10.)).p_2().child(
        input()
            .multiline(true)
            .focus_within(keyboard_ring)
            .placeholder(hint)
            .placeholder_color(|| color(SOFT))
            .h(px(38.))
            .text_color(INK)
            .text_size(px(14.))
            .caret_color(|| color(INK))
            .value(move || {
                r.draft.with(|d| match &read {
                    Some(k) => d
                        .questions
                        .get(k)
                        .map(|a| a.text.clone())
                        .unwrap_or_default(),
                    None => d.notes.clone(),
                })
            })
            .on_change(move |v: &str| {
                s.edit_gate(|d| match &q {
                    Some(k) => d.questions.entry(k.clone()).or_default().text = v.into(),
                    None => d.notes = v.into(),
                })
            })
            .on_composition_change(move |c: &Composition| {
                s.composing.set(c.composing);
                println!("{}", serde_json::json!({"gateIme":c.composing}))
            })
            .submit_behavior(SubmitBehavior::Submit)
            .on_submit(move |_: &str| s.answer(false)),
    )
}
pub(super) fn decision(s: Session) -> View {
    let r = s.review;
    let g = r.gate.get();
    let context = string(&g["contextMd"]);
    let mut questions = view().gap_4();
    let mut free = false;
    for (i, q) in rows(&g["questions"]).iter().enumerate() {
        let key = string(&q["questionId"]);
        let mut head = row()
            .items_start()
            .child(
                view()
                    .flex_1()
                    .child(title(format!("{}.  {}", i + 1, string(&q["prompt"])))),
            );
        let can_type = q["allowFreeText"] != false;
        if can_type {
            let read = key.clone();
            let pick = key.clone();
            head = head.child(
                button("切换多选", move || s.multi(&pick)).p_1().child(
                    text(move || {
                        if r.draft
                            .with(|d| d.questions.get(&read).is_some_and(|a| a.multi))
                        {
                            "多选中"
                        } else {
                            "多选"
                        }
                    })
                    .text_color(SOFT)
                    .text_size(px(13.)),
                ),
            );
        }
        let mut options = row().flex_wrap();
        for o in rows(&q["options"]) {
            let option = string(&o["id"]);
            let selected = option.clone();
            let read = key.clone();
            let pick = key.clone();
            options = options.child(
                button("选择", move || s.pick(&pick, &option))
                    .px_3()
                    .py_2()
                    .bg(WASH)
                    .style_when(
                        move || {
                            r.draft.with(|d| {
                                d.questions
                                    .get(&read)
                                    .is_some_and(|a| a.option_ids.contains(&selected))
                            })
                        },
                        |v| v.bg(tone(0xcde4d7, 0x345343)),
                    )
                    .child(label(string(&o["label"]), 14., INK)),
            );
        }
        let mut group = view().gap_2().child(head).child(options);
        if can_type {
            free = true;
            group = group.child(reply(s, Some(key)))
        }
        questions = questions.child(group);
    }
    if free {
        questions = questions.child(reply(s, None)).child(label(
            "多选和补充内容以文字提交，说明附在最后一道可回复题。",
            12.,
            SOFT,
        ));
    }
    view()
        .flex_1()
        .px_6()
        .pb_4()
        .gap_3()
        .child(heading("需要你拍板"))
        .child(
            scroll().h(px(96.)).child(
                text_view()
                    .markdown(move || Some(SharedString::from(context.clone())))
                    .text_color(INK)
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .selectable(true),
            ),
        )
        .child(scroll().flex_1().child(questions))
        .child(
            text(move || r.reply.get())
                .text_color(INK)
                .text_size(px(14.)),
        )
        .child(
            row()
                .child(label("Enter 提交    Shift + Enter 换行", 12., SOFT))
                .child(view().flex_1())
                .child(
                    button("提交决定", move || s.answer(false))
                        .px_4()
                        .py_3()
                        .bg(INK)
                        .child(label("提交决定", 14., PAPER)),
                ),
        )
}
