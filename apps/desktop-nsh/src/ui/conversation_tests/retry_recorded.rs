//! A retry needs a projected owner action, not just the historical retry bit.
use super::*;
use crate::state::AppCommand;

fn screen(variant: &str) -> (Headless, Arc<RuntimeBridge>, String) {
    let detailed = variant == "block_detail";
    let variant = if detailed { "progress_read" } else { variant };
    let mut view = json!({"schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"L",
        "segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[
        {"inputId":"u","attemptId":"a","state":"failed","version":2,"actionIds":["retry_attempt-a"],"retryable":true,
        "failure":{"subject":{"kind":"attempt","attemptId":"a"},"failureStage":"oauth","causeCode":"CREDENTIAL_MISSING",
        "helperLookupSource":"none","helperExists":null,"helperExitKind":null,"retryable":true,"diagnosticId":"diag-1","userSafeMessage":"缺少凭据"}}],
        "rail":[],"actions":[{"subject":{"attemptId":"a"},"version":2,"actionId":"retry_attempt-a","kind":"retry_attempt",
        "enabled":true,"display":{"zh":"","en":""},"target":"","priority":0}],"tombstones":[],"resetRequired":false});
    match variant {
        "interrupted" | "interrupted_unconfirmed" | "interrupted_wrong" => {
            let f = &mut view["attempts"][0]["failure"];
            f["failureStage"] = json!("acp_turn");
            f["causeCode"] = json!("EXECUTION_INTERRUPTED");
            f["userSafeMessage"] = json!("执行中断");
            f["stopConfirmed"] = json!(variant != "interrupted_unconfirmed");
            if variant == "interrupted_wrong" {
                f["subject"]["attemptId"] = json!("other");
            }
        }
        "blocked" | "stop_unconfirmed" | "wrong_subject" | "plain_engine_error" | "tool_denied"
        | "protected" | "stale_protected" | "progress" | "progress_read" => {
            if variant == "progress" {
                view["actions"][0]["kind"] = json!("confirm_retry_attempt");
                view["actions"][0]["actionId"] = json!("confirm_retry_attempt-a");
                view["attempts"][0]["actionIds"] = json!(["confirm_retry_attempt-a"]);
            }
            if matches!(variant, "tool_denied" | "protected" | "stale_protected") {
                view["actions"] = json!([]);
                view["attempts"][0]["actionIds"] = json!([]);
                view["attempts"][0]["retryable"] = json!(false);
            }
            let a = &mut view["attempts"][0];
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
        "again" | "again_old_first" | "ambiguous" => {
            let mut old = view["attempts"][0].clone();
            old["attemptId"] = json!("old");
            old["failure"]["subject"]["attemptId"] = json!("old");
            old["failure"]["diagnosticId"] = json!("diag-old");
            old["actionIds"] = json!([]);
            old["retryable"] = json!(false);
            if variant != "ambiguous" {
                view["attempts"][0]["parentAttemptId"] = json!("old");
            }
            let pos = usize::from(variant != "again_old_first");
            view["attempts"].as_array_mut().unwrap().insert(pos, old);
        }
        "missing_original" => {
            view["attempts"][0]["retryable"] = json!(false);
            view["actions"][0]["enabled"] = json!(false);
            view["actions"][0]["blockedReason"] = json!("retry_original_unavailable");
        }
        "unsupported" => view["actions"] = json!([]),
        "stale" => view["actions"][0]["version"] = json!(1),
        "different" => view["actions"][0]["subject"]["attemptId"] = json!("other"),
        "unknown" | "handoff" | "stale_handoff" => {
            view["attempts"][0]["failure"]["causeCode"] = json!("UNKNOWN");
            view["attempts"][0]["failure"]["userSafeMessage"] = json!("操作未完成");
        }
        _ => {}
    }
    let mut source = json!({"messages":[{"id":"input-u","kind":"user_input","role":"user","inputId":"u",
        "content":"原件","createdAt":"2026-12-27T19:16:12Z"}]});
    if matches!(
        variant,
        "protected"
            | "progress"
            | "progress_read"
            | "stale_protected"
            | "history_protected"
            | "history_replied"
            | "history_running"
    ) {
        let id = match variant {
            "protected" | "progress" | "progress_read" => "diag-1",
            "stale_protected" => "diag-old",
            _ => "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        };
        source["messages"][0]["failure"] = json!({"causeCode":"protected_command_denied",
            "failureStage":"acp_turn","diagnosticId":id,"retryable":false});
        if variant != "protected" {
            source["messages"][0]["failure"]["toolSteps"] =
                json!({"succeeded":8,"denied":1,"failed":3});
        }
    }
    if detailed {
        source["messages"][0]["failure"]["commandBlock"] =
            json!({"reason":"read_root_mutation","response":"reject_once"});
    }
    if matches!(variant, "handoff" | "stale_handoff") {
        view["attempts"][0]["failure"]["failureStage"] = json!("model_load");
        let id = if variant == "handoff" {
            "diag-1"
        } else {
            "diag-2"
        };
        source["messages"][0]["failure"] = json!({"causeCode":"model_handoff_interrupted",
            "failureStage":"model_handoff","diagnosticId":id,"handoffIssue":"summary_too_large"});
    }
    if variant.starts_with("history_") {
        // V1 omits non-retryable failures after a later input. The original
        // page retains only a typed read-only stop, with no current action.
        view["attempts"] = json!([{"inputId":"later","attemptId":"b","state":"answered",
            "version":2,"retryable":false,"actionIds":[]}]);
        view["actions"] = json!([]);
        if variant == "history_replied" {
            source["messages"].as_array_mut().unwrap().push(json!({
                "id":"final","kind":"agent_reply","role":"assistant","replyTo":["input-u"],
                "content":"后来回复","createdAt":"2026-12-27T19:17:12Z"
            }));
        }
        if variant == "history_running" {
            view["attempts"][0]["inputId"] = json!("u");
            view["attempts"][0]["state"] = json!("running");
        }
    }
    mount_source(
        source,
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
    assert!(!has_node(&app, "review-retry"));
    assert_one_row(&app, "retry-recorded-input");
    app.type_text("id:message-editor", "下一条草稿").unwrap();
    assert!(!app.shows("收起详情"));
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
    assert!(!b.submit_recorded_retry(offer, false));
    assert!(rx.try_recv().is_err());
}
#[test]
fn retry_stays_hidden_when_safety_or_the_displayed_action_is_missing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in [
        "ambiguous",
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
            !has_node(&app, "retry-recorded-input") && !has_node(&app, "continue-failed-question"),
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
fn denied_tool_explains_an_interrupted_reply_without_showing_a_command_retry() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _b, _) = screen("tool_denied");
    app.wait_for("工具未获授权，回复中断").unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for(
        "本轮已停止，不会自动重发。此前的操作可能已生效。你可以让助手只继续未完成的步骤。",
    )
    .unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=acp_tool_denied\ndiagnosticId=diag-1")
    );
}

#[test]
fn command_denial_shows_only_confirmed_category_and_permission_reply() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _b, _) = screen("block_detail");
    app.wait_for("部分步骤已完成，未收到答复").unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for("工具调用中，8 次成功，1 次被拦截，3 次失败。\n命令可能修改只读引用目录。已向引擎返回「仅拒绝本次」。").unwrap();
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some(
            "causeCode=protected_command_denied\ndiagnosticId=diag-1\ncommandBlock=ReadRootMutation\npermissionResponse=RejectOnce"
        )
    );
}

#[test]
fn handoff_issue_shows_the_failed_stage_without_promoting_retry() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _b, _) = screen("handoff");
    app.wait_for("压缩一次后仍超出上下文窗口").unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for("已保留原文，没有再次压缩。请选择上下文更长的模型，或缩小本次请求的范围。")
        .unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert!(
        app.screen()
            .clipboard()
            .unwrap()
            .contains("handoffIssue=handoff_summary_too_large")
    );
    drop(app);
    let (mut stale, _b, _) = screen("stale_handoff");
    stale.wait_for("id:failure-details").unwrap();
    assert!(!stale.shows("压缩一次后仍超出上下文窗口"));
}

#[test]
fn protected_stop_is_specific_only_for_its_own_diagnostic_and_cannot_replay() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = screen("protected");
    let mut rx = b.test_worker();
    app.wait_for("本机拦截了命令，回复中断").unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for("本机保护规则拦截了命令，无法通过弹窗放行。引擎结束时没有给出答复。执行记录已保留，原任务未重发。").unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    assert!(!has_node(&app, "continue-failed-question"));
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=protected_command_denied\ndiagnosticId=diag-1")
    );
    while let Ok(command) = rx.try_recv() {
        assert!(!matches!(
            command,
            AppCommand::RetryRecorded(_)
                | AppCommand::RetryInput(..)
                | AppCommand::SendBotMessage { .. }
        ));
    }
    let (mut stale, _b, _) = screen("stale_protected");
    stale.wait_for("工具未获授权，回复中断").unwrap();
    assert!(!stale.shows("本机拦截了命令，回复中断"));
    assert!(!stale.shows("部分步骤已完成，未收到答复"));
}

#[test]
fn command_denial_retries_just_the_selected_attempt_from_the_original_row() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = screen("blocked");
    let mut rx = b.test_worker();
    app.wait_for("命令被拦截，回复中断").unwrap();
    assert_one_row(&app, "retry-recorded-input");
    assert!(!has_node(&app, "review-retry"));
    app.press("id:failure-details").unwrap();
    app.wait_for("重试会带上原文、附件和直接引用的消息，可能产生费用。")
        .unwrap();
    assert!(!has_node(&app, "continue-failed-question"));
    assert_one_row(&app, "retry-recorded-input");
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
    app.press("id:retry-recorded-input").unwrap();
    app.wait_for_gone("id:retry-recorded-input", Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        app.screen()
            .input_text("id:message-editor")
            .unwrap()
            .unwrap_or_default(),
        ""
    );
    assert!(!app.shows("移除引用"));
    let mut count = 0;
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            AppCommand::RetryRecorded(_) => count += 1,
            AppCommand::RetryInput(..) | AppCommand::SendBotMessage { .. } => {
                panic!("manufactured a new input")
            }
            _ => {}
        }
    }
    assert_eq!(count, 1);
}

#[test]
fn command_denial_preserves_pending_input_and_rejects_stale_revisions() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in ["text", "quote", "image", "stale", "ime", "attempt"] {
        let (mut app, b, ws) = screen("blocked");
        let mut rx = b.test_worker();
        app.wait_for("id:retry-recorded-input").unwrap();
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
        app.press("id:retry-recorded-input").unwrap();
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
        let mut clicks = 0;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                AppCommand::RetryRecorded(_) => clicks += 1,
                AppCommand::RetryInput(..) | AppCommand::SendBotMessage { .. } => {
                    panic!("rewrote the input")
                }
                _ => {}
            }
        }
        assert_eq!(
            clicks,
            if matches!(variant, "stale" | "attempt") {
                0
            } else {
                1
            },
            "{variant}"
        );
    }
}

#[test]
fn command_denial_keeps_actions_with_the_receipt_when_resized() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _bridge, _) = screen("blocked");
    app.wait_for("id:retry-recorded-input").unwrap();
    for width in [1024., 940., 1280.] {
        app.set_viewport(Size::new(px(width), px(780.))).unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert_one_row(&app, "retry-recorded-input");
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
        assert_one_row(&app, "retry-recorded-input");
        app.press("id:failure-details").unwrap();
    }
}

#[test]
fn only_latest_linked_failure_can_be_retried_in_either_order() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for case in ["again", "again_old_first"] {
        let (mut app, b, ws) = screen(case);
        app.wait_for("id:retry-recorded-input").unwrap();
        assert!(b.recorded_retry(&ws, "u", "input-u", "diag-old").is_none());
        assert!(b.recorded_retry(&ws, "u", "input-u", "diag-1").is_some());
        assert_one_row(&app, "retry-recorded-input");
    }
}

#[test]
fn missing_original_explains_the_problem_without_an_unsafe_action() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = screen("missing_original");
    app.wait_for("id:failure-details").unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for("无法核对原文、引用或附件。请补充缺失的内容后重新发送。")
        .unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    assert!(b.recorded_retry(&ws, "u", "input-u", "diag-1").is_none());
}

#[test]
fn r46_interruption_requires_an_owned_stop_and_preserves_the_diagnostic() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in [
        "interrupted",
        "interrupted_unconfirmed",
        "interrupted_wrong",
    ] {
        let (mut app, bridge, _) = screen(variant);
        let mut rx = bridge.test_worker();
        if variant == "interrupted" {
            app.wait_for("消息已送达，执行中断").unwrap();
            app.press("id:failure-details").unwrap();
            app.wait_for("引擎已停止，请先核对已执行的操作。重试会带上原文、附件和直接引用的消息，可能产生费用。").unwrap();
            app.press("id:复制诊断信息").unwrap();
            app.wait_for("id:已复制").unwrap();
            assert_eq!(
                app.screen().clipboard(),
                Some("causeCode=execution_interrupted\ndiagnosticId=diag-1")
            );
        } else {
            app.wait_for("回复已中断，请先核对记录。").unwrap();
        }
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn protected_history_keeps_its_receipt_after_a_later_input_without_reviving_actions() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = screen("history_protected");
    let mut rx = b.test_worker();
    app.wait_for("部分步骤已完成，未收到答复").unwrap();
    assert!(!app.shows("正在等待回复"));
    app.press("id:failure-details").unwrap();
    app.wait_for("收起详情").unwrap();
    app.wait_for("工具调用中，8 次成功，1 次被拦截，3 次失败。")
        .unwrap();
    assert!(!has_node(&app, "retry-recorded-input"));
    assert!(!has_node(&app, "continue-failed-question"));
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=protected_command_denied\ndiagnosticId=01ARZ3NDEKTSV4RRFFQ69G5FAV")
    );
    while let Ok(command) = rx.try_recv() {
        assert!(!matches!(
            command,
            AppCommand::RetryRecorded(_)
                | AppCommand::RetryInput(..)
                | AppCommand::SendBotMessage { .. }
        ));
    }
    for (variant, label) in [
        ("history_replied", "已回复"),
        ("history_running", "正在回复"),
    ] {
        let (mut next, _bridge, _) = screen(variant);
        next.wait_for(label).unwrap();
        assert!(!next.shows("本机拦截了命令，回复中断"));
        assert!(!next.shows("部分步骤已完成，未收到答复"));
        assert!(!has_node(&next, "failure-details"));
    }
}

#[test]
fn progress_keeps_the_diagnosis_and_sends_only_after_explicit_confirmation() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, ws) = screen("progress");
    let mut rx = b.test_worker();
    app.wait_for("部分步骤已完成，未收到答复").unwrap();
    let offered = b.recorded_retry(&ws, "u", "input-u", "diag-1").unwrap();
    assert!(offered.needs_confirmation());
    assert!(!b.submit_recorded_retry(offered, false));
    app.type_text("id:message-editor", "保留草稿").unwrap();
    app.press("id:failure-details").unwrap();
    app.wait_for("工具调用中，8 次成功，1 次被拦截，3 次失败。")
        .unwrap();
    app.press("id:复制诊断信息").unwrap();
    app.wait_for("id:已复制").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=protected_command_denied\ndiagnosticId=diag-1")
    );
    app.press("id:failure-details").unwrap();
    app.press("id:retry-recorded-input").unwrap();
    app.wait_for("id:recorded-retry-warning").unwrap();
    app.press("id:retry-recorded-input").unwrap();
    app.wait_for("id:cancel-recorded-retry").unwrap();
    for width in [940., 1280.] {
        app.set_viewport(Size::new(px(width), px(780.))).unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        let bounds = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
        let warning = bounds("id:recorded-retry-warning");
        let confirm = bounds("id:confirm-recorded-retry");
        let opener = bounds("id:retry-recorded-input");
        assert!(
            warning.origin.x.0 >= 0. && warning.origin.x.0 + warning.size.width.0 <= width,
            "{warning:?}"
        );
        assert!(
            confirm.origin.y.0 >= opener.origin.y.0 + opener.size.height.0,
            "{opener:?} {confirm:?}"
        );
        assert!(
            confirm.origin.y.0 + confirm.size.height.0 < bounds("id:message-editor").origin.y.0,
            "{confirm:?}"
        );
    }
    app.press("id:cancel-recorded-retry").unwrap();
    app.wait_for_gone("id:confirm-recorded-retry", Duration::from_secs(1))
        .unwrap();
    while let Ok(cmd) = rx.try_recv() {
        assert!(!matches!(
            cmd,
            AppCommand::RetryRecorded(_)
                | AppCommand::RetryInput(..)
                | AppCommand::SendBotMessage { .. }
        ));
    }
    app.press("id:retry-recorded-input").unwrap();
    app.wait_for("id:confirm-recorded-retry").unwrap();
    app.press("id:confirm-recorded-retry").unwrap();
    app.wait_for("已请求重试").unwrap();
    assert!(!has_node(&app, "confirm-recorded-retry"));
    assert_eq!(
        app.screen()
            .input_text("id:message-editor")
            .unwrap()
            .unwrap_or_default(),
        "保留草稿"
    );
    let mut count = 0;
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            AppCommand::RetryRecorded(click) => {
                assert!(click.needs_confirmation());
                count += 1;
            }
            AppCommand::RetryInput(..) | AppCommand::SendBotMessage { .. } => {
                panic!("unexpected replacement input")
            }
            _ => {}
        }
    }
    assert_eq!(count, 1);
}

#[test]
fn progress_confirmation_cannot_follow_a_changed_offer() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for change in ["version", "kind", "revoked"] {
        let (mut app, b, ws) = screen("progress");
        let mut rx = b.test_worker();
        app.wait_for("id:retry-recorded-input").unwrap();
        app.press("id:retry-recorded-input").unwrap();
        app.wait_for("id:confirm-recorded-retry").unwrap();
        // Keep the action captured by the open row. A live repaint may already
        // remove its button before a queued activation reaches the bridge.
        let frozen = b.recorded_retry(&ws, "u", "input-u", "diag-1").unwrap();
        assert!(frozen.needs_confirmation());
        b.update_snapshot(|s| {
            let v = &mut s.projections.get_mut(&ws).unwrap().wire;
            match change {
                "version" => v.attempts[0].version += 1,
                "kind" => {
                    v.actions[0].kind = "retry_attempt".into();
                    v.actions[0].action_id = "retry_attempt-a".into();
                    v.attempts[0].action_ids = vec!["retry_attempt-a".into()];
                }
                _ => v.actions[0].enabled = false,
            }
        });
        assert!(!b.submit_recorded_retry(frozen, true), "{change}");
        app.wait_for_gone("id:confirm-recorded-retry", Duration::from_secs(1))
            .unwrap_or_else(|e| panic!("{change}: {e}"));
        assert_eq!(
            has_node(&app, "retry-recorded-input"),
            change == "kind",
            "{change}"
        );
        app.wait_for("未提交重试。请查看这条消息的最新状态。")
            .unwrap_or_else(|e| panic!("{change}: {e}"));
        assert!(!app.shows("已请求重试"));
        while let Ok(cmd) = rx.try_recv() {
            assert!(
                !matches!(
                    cmd,
                    AppCommand::RetryRecorded(_)
                        | AppCommand::RetryInput(..)
                        | AppCommand::SendBotMessage { .. }
                ),
                "{change}"
            );
        }
    }
}

#[test]
fn confirmed_read_only_progress_still_takes_one_click() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, b, _) = screen("progress_read");
    let mut rx = b.test_worker();
    app.wait_for("部分步骤已完成，未收到答复").unwrap();
    app.press("id:retry-recorded-input").unwrap();
    app.wait_for("已请求重试").unwrap();
    assert!(!has_node(&app, "confirm-recorded-retry"));
    let mut count = 0;
    while let Ok(cmd) = rx.try_recv() {
        if let AppCommand::RetryRecorded(click) = cmd {
            assert!(!click.needs_confirmation());
            count += 1;
        }
    }
    assert_eq!(count, 1);
}
