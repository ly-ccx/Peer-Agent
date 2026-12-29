use super::*;

fn history() -> Vec<serde_json::Value> {
    vec![
        json!({"id":"old","role":"user","inputId":"i","content":"原图是什么？","quoteRefs":["parent","引用的父问题"]}),
        json!({"id":"later","role":"user","content":"另一个问题"}),
        json!({"id":"done","role":"assistant","kind":"agent_reply","replyTo":["later"],"content":"先前的答复"}),
    ]
}

fn answer() -> serde_json::Value {
    json!({"id":"retried","turnId":"retry","kind":"agent_reply","role":"assistant","content":"新答复",
        "replyTo":["old"],"quoteRefs":["old","原图是什么？"]})
}

fn activity(ws: &str, revision: u64, text: &str) -> BotActivityNotification {
    let steps: Vec<_> = (0..7)
        .map(|n| json!({"id":format!("s{n}"),"toolName":"read_file","status":"running"}))
        .collect();
    BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{
        "turnId":"retry","conversationId":"","phase":"responding","revision":revision,"replyText":text,
        "replyTo":["old"],"segments":steps}})).unwrap()
}

#[test]
fn retry_order_is_append_only_across_live_refresh_cold_open_and_older_pages() {
    let mut state = crate::state::RuntimeSnapshot::default();
    let load = |messages: &[serde_json::Value]| {
        decode_read_conversation(
            serde_json::from_value(json!({"ok":true,"messages":messages})).unwrap(),
        )
    };
    let mut rows = history();
    let chat = state.conversations.entry("ws".into()).or_default();
    merge_conversation_page(chat, load(&rows), false);
    let check = |c: &ConversationThreadState, id: &str| {
        assert_eq!(
            c.messages.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["old", "later", "done", id]
        );
        assert!(c.messages[2].quote.is_none());
        let q = c.messages[3]
            .quote
            .as_ref()
            .expect("retry references its actual user row");
        assert_eq!((&*q.message_id, &*q.excerpt), ("old", "原图是什么？"));
    };
    merge_bot_activity(&mut state, activity("ws", 1, "新答"));
    let chat = state.conversations.get_mut("ws").unwrap();
    check(chat, "live:retry");
    merge_conversation_page(chat, load(&rows), false);
    check(chat, "live:retry");
    rows.push(answer());
    merge_conversation_page(chat, load(&rows), false);
    check(chat, "retried");
    let mut cold = ConversationThreadState::default();
    merge_conversation_page(&mut cold, load(&rows[3..]), false);
    assert_eq!(cold.messages[0].quote.as_ref().unwrap().message_id, "old");
    merge_conversation_page(&mut cold, load(&rows[..3]), true);
    check(&cold, "retried");
    merge_conversation_page(&mut cold, load(&rows), false);
    check(&cold, "retried");
}

#[test]
fn retry_order_shows_a_single_footer_and_clickable_quote_after_first_text() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = mount(json!({"messages":history()}), 1080.);
    b.update_snapshot(|s| merge_bot_activity(s, activity(&ws, 1, "")));
    app.wait_for("id:inspect-live:retry").unwrap();
    app.wait_for("正在处理…").unwrap();
    let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
    let status = bounds("id:conversation-processing-slot");
    let trace = bounds("id:inspect-live:retry");
    assert!(trace.origin.x >= status.origin.x + status.size.width);
    let center = |y: f32, h: f32| y + h / 2.;
    assert!(
        (center(trace.origin.y.0, trace.size.height.0)
            - center(status.origin.y.0, status.size.height.0))
        .abs()
            < 2.0,
        "{trace:?} {status:?}"
    );
    assert!(trace.origin.y > bounds("id:bubble-done").origin.y);
    assert_eq!(
        app.screen()
            .texts()
            .iter()
            .filter(|s| **s == "查看过程记录")
            .count(),
        1
    );
    app.press("id:inspect-live:retry").unwrap();
    app.wait_for("id:process-step-6").unwrap();
    app.press("关闭过程记录").unwrap();
    b.update_snapshot(|s| merge_bot_activity(s, activity(&ws, 2, "新答")));
    app.wait_for_gone("正在处理…", Duration::from_secs(1))
        .unwrap();
    app.wait_for("id:reply-quote-live:retry").unwrap();
    app.wait_for("id:inspect-live:retry").unwrap();
    let mut rows = history();
    rows.push(answer());
    b.update_snapshot(|s| {
        merge_conversation_page(
            s.conversations.get_mut(&ws).unwrap(),
            decode_read_conversation(
                serde_json::from_value(json!({"ok":true,"messages":rows})).unwrap(),
            ),
            false,
        )
    });
    app.wait_for("id:reply-quote-retried").unwrap();
    app.press("id:reply-quote-retried").unwrap();
    app.wait_for("id:user-body-i").unwrap();
    app.wait_for("id:highlighted-user").unwrap();
    let anchor = app
        .screen()
        .layout("id:highlighted-user")
        .unwrap()
        .unwrap()
        .bounds;
    assert_eq!(
        anchor.origin.y,
        app.screen()
            .layout("id:bubble-i")
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
    );
}

#[test]
fn retry_order_respects_later_failed_questions_and_identical_timestamps() {
    let mut state = crate::state::RuntimeSnapshot::default();
    let raw = json!({"ok":true,"messages":[
      {"id":"old","role":"user","content":"原图是什么？","createdAt":"2026-12-21T07:16:22Z"},
      {"id":"later","role":"user","pending":"failed","content":"未成功","createdAt":"2026-12-21T07:16:22Z"}]});
    let chat = state.conversations.entry("ws".into()).or_default();
    merge_conversation_page(
        chat,
        decode_read_conversation(serde_json::from_value(raw).unwrap()),
        false,
    );
    merge_bot_activity(&mut state, activity("ws", 1, "新答"));
    let c = &state.conversations["ws"];
    assert_eq!(c.messages[1].id, "later");
    assert_eq!(c.messages[2].quote.as_ref().unwrap().message_id, "old");
}

#[test]
fn retry_order_composer_matches_history_with_and_without_scrubber() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for extra in [0, 3] {
        let mut rows = history();
        rows.extend(
            (0..extra).map(
                |n| json!({"id":format!("u{n}"),"role":"user","content":format!("附加消息{n}")}),
            ),
        );
        let (mut app, b, ws) = mount(json!({"messages":rows}), 1180.);
        b.update_snapshot(|s| merge_bot_activity(s, activity(&ws, 1, "")));
        for w in [1380., 930., 1150.] {
            app.set_viewport(Size::new(px(w), px(1180.))).unwrap();
            app.wait(Duration::from_millis(100)).unwrap();
            app.wait_for("id:inspect-live:retry").unwrap();
            let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
            let composer = bounds("id:composer-card");
            for id in ["id:bubble-done", "id:main-processing-column"] {
                let other = bounds(id);
                assert!(
                    (other.origin.x.0 - composer.origin.x.0).abs() < 1.
                        && (other.size.width.0 - composer.size.width.0).abs() < 1.,
                    "{id} extra {extra} w={w} {other:?} != {composer:?}"
                );
            }
            let trace = bounds("id:inspect-live:retry");
            assert!(
                trace.origin.x.0 + trace.size.width.0
                    <= composer.origin.x.0 + composer.size.width.0 + 1.
            );
            assert!(composer.size.width.0 <= 760.);
        }
    }
}
