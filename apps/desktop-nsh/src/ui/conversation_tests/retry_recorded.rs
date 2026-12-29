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
    app.type_text("id:message-editor", "下一条草稿").unwrap();
    app.press("id:failure-details").unwrap();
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
    b.update_snapshot(|s| {
        s.access_revisions.insert(ws.clone(), 2);
    });
    assert!(!b.submit_recorded_retry(offer));
    assert!(rx.try_recv().is_err());
}
#[test]
fn retry_stays_hidden_when_safety_or_the_displayed_action_is_missing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in ["unsupported", "stale", "different", "unknown"] {
        let (mut app, b, _) = screen(variant);
        let mut rx = b.test_worker();
        app.wait_for("id:failure-details").unwrap();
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
