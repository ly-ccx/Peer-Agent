//! A retry needs a projected owner action, not just the historical retry bit.
use super::*;
use crate::state::AppCommand;

fn screen(variant: &str) -> (Headless, Arc<RuntimeBridge>, String) {
    let mut view = json!({"schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"L",
        "segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[
        {"inputId":"u","attemptId":"a","state":"failed","version":2,"actionIds":["retry_attempt-a"],"retryable":true,
        "failure":{"subject":{"kind":"attempt","attemptId":"a"},"failureStage":"oauth","causeCode":"CREDENTIAL_MISSING",
        "helperLookupSource":"none","helperExists":null,"helperExitKind":null,"retryable":true,"diagnosticId":"diag-1","userSafeMessage":"缺少凭据"}}],
        "rail":[],"actions":[{"subject":{"attemptId":"a"},"version":2,"actionId":"retry_attempt-a","kind":"retry_attempt",
        "enabled":true,"display":{"zh":"","en":""},"target":"","priority":0}],"tombstones":[],"resetRequired":false});
    match variant {
        "blocked" | "stop_unconfirmed" | "wrong_subject" | "plain_engine_error" => {
            view["actions"] = json!([]);
            let a = &mut view["attempts"][0];
            a["actionIds"] = json!([]);
            a["retryable"] = json!(false);
            let f = &mut a["failure"];
            f["failureStage"] = json!("acp_turn");
            f["stopConfirmed"] = json!(variant != "stop_unconfirmed");
            f["retryable"] = json!(false);
            if variant == "wrong_subject" {
                f["subject"]["attemptId"] = json!("other");
            }
            if variant == "plain_engine_error" {
                f["causeCode"] = json!("ENGINE_ERROR");
                f["userSafeMessage"] = json!("引擎报告错误");
            } else {
                f["causeCode"] = json!("ADMISSION_DENIED");
                f["userSafeMessage"] = json!("运行权限不足");
            }
        }
        "unsupported" => view["actions"] = json!([]),
        "stale" => view["actions"][0]["version"] = json!(1),
        "different" => view["actions"][0]["subject"]["attemptId"] = json!("other"),
        "unknown" => {
            view["attempts"][0]["failure"]["causeCode"] = json!("UNKNOWN");
            view["attempts"][0]["failure"]["userSafeMessage"] = json!("操作未完成");
        }
        _ => {}
    }
    mount_source(
        json!({"messages":[{"id":"input-u","kind":"user_input","role":"user","inputId":"u",
        "content":"原件","createdAt":"2026-12-27T19:16:12Z"}]}),
        870.,
        RuntimeBridge::new_isolated(),
        true,
        Some("L"),
        |s| {
            let ws = default_bot(&s.bots).unwrap().workspace_id.clone();
            let bot = s
                .bots
                .iter_mut()
                .find(|bot| bot.workspace_id == ws)
                .unwrap();
            bot.bot_id = "fixture-registration".into();
            bot.logical_conversation_id = "L".into();
            s.projections
                .insert(ws, serde_json::from_value(view).unwrap());
        },
    )
}

#[test]
fn retry_is_a_single_scoped_action_without_composer_submit() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = screen("safe");
    let mut rx = b.test_worker();
    app.wait_for("id:failure-details").unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    assert_one_row(&app, "review-retry");
    app.type_text("id:message-editor", "下一条草稿").unwrap();
    app.press("id:review-retry").unwrap();
    app.wait_for("原请求尚未发出。重试会用原文和附件发起一次新请求，可能产生费用。")
        .unwrap();
    while let Ok(command) = rx.try_recv() {
        assert!(!matches!(
            command,
            AppCommand::RetryRecorded(_)
                | AppCommand::RetryInput(..)
                | AppCommand::SendBotMessage { .. }
        ));
    }
    app.wait_for("id:retry-recorded-input").unwrap();
    let offer = b.recorded_retry(&ws, "u", "input-u", "diag-1").unwrap();
    app.press("id:retry-recorded-input").unwrap();
    app.wait_for_gone("id:retry-recorded-input", Duration::from_secs(1))
        .unwrap();
    let mut clicks = 0;
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            AppCommand::RetryRecorded(seen) => {
                assert_eq!(*seen, offer);
                clicks += 1;
            }
            AppCommand::RetryInput(..) | AppCommand::SendBotMessage { .. } => {
                panic!("rewrote the input")
            }
            _ => {}
        }
    }
    assert_eq!(clicks, 1);
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("下一条草稿")
    );
    b.update_snapshot(|s| {
        s.access_revisions.insert(ws.clone(), 2);
    });
    assert!(!b.submit_recorded_retry(offer));
    assert!(rx.try_recv().is_err());
}
#[test]
fn retry_stays_hidden_when_safety_or_the_displayed_action_is_missing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in [
        "unsupported",
        "stale",
        "different",
        "unknown",
        "stop_unconfirmed",
        "wrong_subject",
        "plain_engine_error",
    ] {
        let (mut app, b, _) = screen(variant);
        let mut rx = b.test_worker();
        app.wait_for("id:failure-details").unwrap();
        assert!(
            !has_node(&app, "review-retry") && !has_node(&app, "continue-failed-question"),
            "{variant}"
        );
        app.press("id:failure-details").unwrap();
        app.wait_for("收起详情").unwrap();
        assert!(!has_node(&app, "retry-recorded-input"), "{variant}");
        while let Ok(cmd) = rx.try_recv() {
            assert!(!matches!(
                cmd,
                AppCommand::RetryRecorded(_) | AppCommand::SendBotMessage { .. }
            ));
        }
    }
}

fn assert_one_row(app: &Headless, action: &str) {
    let bounds = |id: &str| {
        app.screen()
            .layout(&format!("id:{id}"))
            .unwrap()
            .unwrap()
            .bounds
    };
    let row = bounds("message-receipt");
    let primary = bounds(action);
    let details = bounds("failure-details");
    assert!(
        (primary.origin.y.0 - details.origin.y.0).abs() < 1.,
        "{primary:?} {details:?}"
    );
    assert!(
        row.size.height.0 <= 32.,
        "metadata wrapped into a separate row: {row:?}"
    );
    assert!(
        primary.origin.x.0 + primary.size.width.0 <= details.origin.x.0,
        "{primary:?} {details:?}"
    );
}

#[test]
fn command_denial_opens_an_editable_quoted_question_and_never_sends() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = screen("blocked");
    let mut rx = b.test_worker();
    app.wait_for("命令被拦截，回复中断").unwrap();
    assert_one_row(&app, "continue-failed-question");
    assert!(!has_node(&app, "review-retry"));
    app.press("id:failure-details").unwrap();
    app.wait_for("引擎已收到消息。本机权限拦下了一条命令，引擎未返回正文。继续提问只会填写草稿，检查后再发送。").unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    assert_one_row(&app, "continue-failed-question");
    let copy = app
        .screen()
        .layout("id:复制诊断信息")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(copy.size.width.0 < 210., "{copy:?}");
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=acp_command_denied\ndiagnosticId=diag-1")
    );
    app.press("id:failure-details").unwrap();
    app.press("id:continue-failed-question").unwrap();
    app.wait_for("移除引用").unwrap();
    let question =
        "请根据这条提问和已有结果直接回答，不要再执行命令或调用工具。信息不足的地方请明确指出。";
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some(question)
    );
    app.type_text("id:message-editor", "补充").unwrap();
    assert!(
        app.screen()
            .input_text("id:message-editor")
            .unwrap()
            .unwrap()
            .contains("补充")
    );
    while let Ok(cmd) = rx.try_recv() {
        assert!(!matches!(
            cmd,
            AppCommand::RetryRecorded(_)
                | AppCommand::RetryInput(..)
                | AppCommand::SendBotMessage { .. }
        ));
    }
}

#[test]
fn command_denial_preserves_pending_input_and_rejects_stale_revisions() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in ["text", "quote", "image", "stale", "ime", "attempt"] {
        let (mut app, b, ws) = screen("blocked");
        let mut rx = b.test_worker();
        app.wait_for("id:continue-failed-question").unwrap();
        match variant {
            "text" => app.type_text("id:message-editor", "已有草稿").unwrap(),
            "quote" => {
                app.press("引用回复").unwrap();
                app.wait_for("移除引用").unwrap();
            }
            "image" => {
                let mut event = nsh_core::PasteEvent::new("");
                event.files.push(nsh_core::PastedFile::new(
                    "clip.png",
                    "image/png",
                    nsh_core::image::rgba_png(1, 1, &[229, 57, 53, 255]),
                ));
                app.paste("id:message-editor", &event).unwrap();
                app.wait_for("id:composer-send").unwrap();
            }
            "ime" => app.compose("id:message-editor", "待确认").unwrap(),
            "attempt" => b.update_snapshot(|s| {
                s.projections.get_mut(&ws).unwrap().wire.attempts[0].version += 1
            }),
            _ => b.update_snapshot(|s| {
                s.access_revisions.insert(ws.clone(), 2);
            }),
        };
        app.press("id:continue-failed-question").unwrap();
        if matches!(variant, "text" | "quote" | "image") {
            app.wait_for("请先保存或清空当前草稿。").unwrap();
        }
        let value = app
            .screen()
            .input_text("id:message-editor")
            .unwrap()
            .unwrap_or_default()
            .to_owned();
        assert!(!value.contains("请根据这条"), "{variant}: {value}");
        if variant == "text" {
            assert_eq!(value, "已有草稿");
        }
        if variant == "image" {
            assert!(has_node(&app, "composer-send"));
        }
        if variant == "quote" {
            app.press("移除引用").unwrap();
            app.wait_for_gone("移除引用", Duration::from_secs(1))
                .unwrap();
        }
        while let Ok(cmd) = rx.try_recv() {
            assert!(!matches!(
                cmd,
                AppCommand::RetryRecorded(_)
                    | AppCommand::RetryInput(..)
                    | AppCommand::SendBotMessage { .. }
            ));
        }
    }
}

#[test]
fn command_denial_keeps_actions_with_the_receipt_when_resized() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _bridge, _) = screen("blocked");
    app.wait_for("id:continue-failed-question").unwrap();
    for width in [1024., 940., 1280.] {
        app.set_viewport(Size::new(px(width), px(780.))).unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert_one_row(&app, "continue-failed-question");
        let bounds = app
            .screen()
            .layout("id:message-receipt")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            bounds.origin.x.0 >= 0. && bounds.origin.x.0 + bounds.size.width.0 <= width,
            "{bounds:?}"
        );
        app.press("id:failure-details").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert_one_row(&app, "continue-failed-question");
        app.press("id:failure-details").unwrap();
    }
}
