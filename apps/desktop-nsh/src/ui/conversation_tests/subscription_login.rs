use super::*;
use crate::rpc::{OAuthSessionPhase, OAuthSessionState, SettingsSection};
use crate::state::AppCommand;

use crate::state::subscription::fixture;
use peer_contract::events::OAuthEvent;

fn chatgpt() -> String {
    let table: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/protocol/contracts/native-cli/model-oauth-registry.json"
    )))
    .unwrap();
    let p = table["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["authMethod"] == "oauth_chatgpt")
        .unwrap();
    let mut url = reqwest::Url::parse(p["login"]["authorizationUrl"].as_str().unwrap()).unwrap();
    url.query_pairs_mut()
        .append_pair("client_id", p["clientId"].as_str().unwrap())
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", p["login"]["redirectUri"].as_str().unwrap())
        .append_pair("state", "test")
        .append_pair("code_challenge", "fixture")
        .append_pair("code_challenge_method", "S256");
    url.into()
}

fn event(auth: &str, target: &str) -> OAuthEvent {
    let device = auth == "oauth_grok";
    OAuthEvent {
        session_id: "current".into(),
        provider_id: Some("model-entry".into()),
        auth_method: Some(auth.into()),
        flow: Some(if device { "device" } else { "pkce" }.into()),
        authorization_url: Some(target.into()),
        user_code: device.then(|| "PAIR-TEST".into()),
        expires_at: device
            .then(|| peer_contract::events::TimeStamp::Iso("2099-01-01T00:00:00Z".into())),
        ..Default::default()
    }
}

fn prompt(auth: &str, target: &str) -> (Headless, Arc<RuntimeBridge>) {
    let (mut app, bridge, _) = mount(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"settings"}]}),
        1360.,
    );
    let rows = serde_json::from_value::<Vec<peer_contract::responses::Provider>>(json!([{
        "id":"model-entry","groupId":"channel","name":"Subscription","model":"model",
        "enabled":true,"isDefault":true,"channelId":"openai","provider":"openai",
        "authMethod":auth,"oauthStatus":{"status":"expired"}
    }]))
    .unwrap();
    let e = event(auth, target);
    fixture::prepare(Some(e.clone()), true);
    bridge.update_snapshot(|s| {
        s.locale = "zh".into();
        s.providers = crate::rpc::decode_providers_list(&rows);
        s.oauth_session = Some(OAuthSessionState {
            domain: "llm".into(),
            session_id: "current".into(),
            provider_or_server_id: "model-entry".into(),
            flow: e.flow.clone().unwrap(),
            authorization_url: target.into(),
            user_code: e.user_code.clone(),
            expires_at: e.expires_at.as_ref().map(|t| t.as_display_string()),
            status: OAuthSessionPhase::AwaitingAuthorization,
            message: None,
        });
    });
    bridge.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Providers));
    app.wait_for("在浏览器中登录").unwrap();
    (app, bridge)
}

#[test]
fn subscription_button_reports_open_result() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (method, target) in [
        ("oauth_chatgpt", chatgpt()),
        (
            "oauth_grok",
            "https://accounts.x.ai/verify?user_code=PAIR-TEST".into(),
        ),
    ] {
        let (mut app, b) = prompt(method, &target);
        assert_eq!(fixture::count(), 0);
        app.press("在浏览器中登录").unwrap();
        app.wait_for("已请求系统打开浏览器，请在浏览器中完成授权。")
            .unwrap();
        assert!(app.screen().opened_urls().is_empty());
        assert_eq!(fixture::count(), 1, "system browser handoff");
        assert!(b.snapshot().oauth_session.unwrap().pending());
        fixture::prepare(Some(event(method, &target)), false);
        app.press("在浏览器中登录").unwrap();
        app.wait_for("系统未能打开登录页。请检查默认浏览器后再试。")
            .unwrap();
        assert_eq!(fixture::count(), 1);
        fixture::prepare(None, true);
        app.press("在浏览器中登录").unwrap();
        app.wait_for("无法确认当前登录请求。请取消授权后重新登录。")
            .unwrap();
        assert_eq!(fixture::count(), 0);
    }
}

#[test]
fn subscription_handoff_rejects_stale_disconnected_and_wrong_targets() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let target = chatgpt();
    for case in [
        "wrong-session",
        "wrong-channel",
        "wrong-method",
        "disconnected",
        "expired",
        "endpoint",
        "callback",
        "duplicate",
    ] {
        let url = match case {
            "endpoint" => target.replace("auth.openai.com", "auth.openai.com.example.invalid"),
            "callback" => target.replace("localhost", "example.invalid"),
            "duplicate" => format!("{target}&state=again"),
            _ => target.clone(),
        };
        let (mut app, b) = prompt("oauth_chatgpt", &url);
        let mut e = event("oauth_chatgpt", &url);
        match case {
            "wrong-session" => e.session_id = "replaced".into(),
            "wrong-channel" => e.provider_id = Some("other".into()),
            "wrong-method" => e.auth_method = Some("oauth_grok".into()),
            "disconnected" => b.update_snapshot(|s| s.connected = false),
            "expired" => {
                let t = "2024-01-01T00:00:00Z";
                e.expires_at = Some(peer_contract::events::TimeStamp::Iso(t.into()));
                b.update_snapshot(|s| {
                    s.oauth_session.as_mut().unwrap().expires_at = Some(t.into())
                });
            }
            _ => {}
        }
        if case == "expired" {
            app.wait(Duration::from_millis(160)).unwrap();
        }
        fixture::prepare(Some(e), true);
        app.press("在浏览器中登录").unwrap();
        if case == "disconnected" {
            app.wait_for("登录状态待核对").unwrap();
            assert!(!app.shows("在浏览器中登录") && !app.shows("尚未配置模型渠道"));
        } else {
            app.wait_for("无法确认当前登录请求。请取消授权后重新登录。")
                .unwrap();
        }
        assert_eq!(fixture::count(), 0, "{case}");
        assert!(app.screen().opened_urls().is_empty());
    }
}

#[test]
fn registry_limits_device_sign_in_to_exact_browser_origins() {
    use peer_core_rpc::subscription::accepts_prompt;
    for target in [
        "https://auth.x.ai/login",
        "https://accounts.x.ai/login",
        "https://grok.com/login",
        "https://x.ai/login",
    ] {
        assert!(accepts_prompt("oauth_grok", "device", target));
        assert!(!accepts_prompt("oauth_chatgpt", "pkce", target));
    }
    for target in [
        "http://x.ai/login",
        "https://x.ai:9800/login",
        "https://x.ai.example.invalid/login",
        "https://x.ai@login.example.invalid/",
        "https://other@x.ai/",
        "https://x.ai/?device_code=x",
        "https://x.ai/#secret",
    ] {
        assert!(!accepts_prompt("oauth_grok", "device", target));
    }
}

fn allow_original_channel(bridge: &RuntimeBridge) {
    use peer_contract::directory::{Conditions, DirectoryGroup};
    bridge.update_snapshot(|s| {
        let row = &s.providers[0];
        s.edits.catalog = Some(Arc::new(crate::rpc::directory::Catalog {
            scope: "fixture".into(),
            actions: vec![],
            create: String::new(),
            disabled: Default::default(),
            unverified: Default::default(),
            groups: vec![DirectoryGroup {
                id: row.group_id.clone(),
                name: row.name.clone(),
                channel_id: row.channel_id.clone(),
                auth_method: row.auth_method.clone(),
                base_url: row.base_url.clone(),
                rows: vec![],
                conditions: Conditions {
                    complete: Some("current".into()),
                    rename: None,
                    address: None,
                },
            }],
        }));
        s.edits.conditions.insert(
            row.id.clone(),
            peer_contract::responses::ProviderConditions {
                complete: "current".into(),
                rename: String::new(),
                address: String::new(),
            },
        );
    });
}

#[test]
fn subscription_receipt_stays_at_the_origin_and_requires_both_facts() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (method, target) in [
        ("oauth_chatgpt", chatgpt()),
        (
            "oauth_grok",
            "https://accounts.x.ai/verify?user_code=PAIR-TEST".into(),
        ),
    ] {
        let (mut app, b) = prompt(method, &target);
        allow_original_channel(&b);
        b.update_snapshot(|s| {
            let flow = s.oauth_session.as_mut().unwrap();
            flow.clear_prompt();
            flow.status = OAuthSessionPhase::Confirming;
        });
        app.wait_for("正在确认登录结果…").unwrap();
        assert!(!app.shows("登录成功") && !app.shows("在浏览器中登录"));
        assert!(!app.shows("PAIR-TEST"));
        b.update_snapshot(|s| {
            s.oauth_session
                .as_mut()
                .unwrap()
                .settle_subscription(None, true)
        });
        app.wait_for("登录结果待核对").unwrap();
        assert!(!app.shows("登录成功") && !app.shows("启动授权登录"));
        b.update_snapshot(|s| {
            let row = &mut s.providers[0];
            row.oauth_status = Some("connected".into());
            row.connected = true;
        });
        app.wait_for("登录成功").unwrap();
        app.wait_for("重新登录").unwrap();
        assert!(!app.shows("启动授权登录") && !app.shows("取消授权"));
        b.update_snapshot(|s| {
            s.oauth_session.as_mut().unwrap().provider_or_server_id = "other".into()
        });
        app.wait_for_gone("登录成功", Duration::from_secs(2))
            .unwrap();
        assert!(app.shows("重新登录"));
        b.update_snapshot(|s| s.oauth_session = None);
        app.wait_for("当前订阅账号已登录，无需重复授权。").unwrap();
        assert!(!app.shows("启动授权登录"));
        assert_eq!(fixture::count(), 0);
    }
}

#[test]
fn unsuccessful_relogin_keeps_current_account_separate_and_never_reopens_browser() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (reason, caption) in [
        ("CANCELLED", "已取消本次登录"),
        ("model_oauth_account_changed", "本次登录未完成"),
        ("model_oauth_timeout", "本次登录未完成"),
        ("model_oauth_commit_unknown", "登录结果待核对"),
    ] {
        let (mut app, b) = prompt("oauth_chatgpt", &chatgpt());
        allow_original_channel(&b);
        b.update_snapshot(|s| {
            let row = &mut s.providers[0];
            row.oauth_status = Some("connected".into());
            row.connected = true;
            s.oauth_session
                .as_mut()
                .unwrap()
                .settle_subscription(Some(reason), true);
        });
        app.wait_for(caption).unwrap();
        assert!(!app.shows("登录成功") && !app.shows("在浏览器中登录"));
        if reason == "model_oauth_commit_unknown" {
            assert!(!app.shows("重新登录"));
            app.wait_for("刷新状态").unwrap();
        } else {
            app.wait_for("重新登录").unwrap();
        }
        assert_eq!(fixture::count(), 0);
    }
}

#[test]
fn disconnected_login_drops_the_prompt_and_refresh_only_reports_the_current_channel() {
    use crate::state::subscription::{interrupted, reviewed};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, bridge) = prompt("oauth_chatgpt", &chatgpt());
    allow_original_channel(&bridge);
    let mut directory = bridge.snapshot().providers;
    bridge.update_snapshot(|s| {
        interrupted(s);
        s.connected = false;
        s.reconnecting = true;
        s.settings_domain_errors
            .insert("providers".into(), "load failed".into());
    });
    app.wait_for("登录状态待核对").unwrap();
    assert!(!app.shows("尚未配置模型渠道"));
    assert!(!app.shows("在浏览器中登录"));
    let receipt = bridge.snapshot().oauth_session.unwrap();
    assert_eq!(receipt.status, OAuthSessionPhase::CheckRequired);
    assert!(receipt.authorization_url.is_empty());
    assert!(
        !app.screen()
            .matches("id:providers-load-error-card")
            .unwrap()
    );
    bridge.update_snapshot(|s| {
        s.settings_domain_errors.remove("providers");
        s.connected = true;
        s.reconnecting = false;
    });
    // The transport invalidates the old catalog on both edges. A new read
    // must complete before the result can be reconciled.
    assert!(bridge.snapshot().providers.is_empty());
    directory[0].oauth_status = Some("recovery_required".into());
    bridge.update_snapshot(|s| {
        s.providers = directory;
        reviewed(s, &receipt);
        assert_eq!(s.oauth_session.as_ref(), Some(&receipt));
        s.providers[0].connected = true;
        s.providers[0].oauth_status = Some("connected".into());
        let mut stale = receipt.clone();
        stale.session_id = "previous".into();
        reviewed(s, &stale);
        assert_eq!(s.oauth_session.as_ref(), Some(&receipt));
    });
    app.wait_for("登录结果待核对").unwrap();
    bridge.update_snapshot(|s| reviewed(s, &receipt));
    app.wait_for("当前订阅账号已登录，无需重复授权。").unwrap();
    assert!(!app.shows("登录成功") && !app.shows("在浏览器中登录"));
    assert_eq!(fixture::count(), 0);
}
