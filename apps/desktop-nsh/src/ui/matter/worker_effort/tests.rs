use super::*;
use crate::{
    rpc::{MatterDetailSnapshot, MatterRunItem, RuntimeEngineOption, RuntimeModelOption},
    ui::i18n::Locale,
};
use serde_json::json;
use nsh_core::geometry::size;

fn key() -> RunKey {
    RunKey {
        ws: "workspace".into(),
        session: "worker-97".into(),
        epoch: 3,
        expected: Some("conversation".into()),
    }
}
fn fact() -> WorkerEffortView {
    WorkerEffortView {
        key: "a".repeat(64),
        revision: 8,
        instance_id: "acp-worker".into(),
        model_id: "gemini-4-neon".into(),
        current_effort: Some("xhigh".into()),
        next_effort: None,
    }
}
fn session(fact: WorkerEffortView) -> Value {
    json!({"workspaceId":"workspace","sessionId":"worker-97","conversationId":"conversation",
        "followUpEpoch":3,"runtimeIdentity":{"model":"gemini-4-neon","effort":"xhigh"},
        "workerEffort":fact})
}
fn catalog() -> RuntimeCatalogState {
    let engine = RuntimeEngineOption {
        kind: "acp".into(),
        instance_id: Some("acp-worker".into()),
        acp_product_id: Some("antigravity".into()),
        id: "acp-worker".into(),
        admitted: true,
        supported_efforts: vec!["max".into()],
        models: vec![
            RuntimeModelOption {
                id: "other".into(),
                is_default: true,
                supported_efforts: vec!["max".into()],
                ..Default::default()
            },
            RuntimeModelOption {
                id: "gemini-4-neon".into(),
                label: "Gemini Neon".into(),
                supported_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    RuntimeCatalogState {
        engines: vec![engine],
        loaded: true,
        ..Default::default()
    }
}
#[test]
fn only_exact_instance_and_model_offer_their_own_efforts() {
    let mut c = catalog();
    let f = fact();
    let get = |c: &RuntimeCatalogState, f: &WorkerEffortView| {
        options(c, f.clone(), UiStrings::for_locale(Locale::En)).segments
    };
    assert_eq!(
        get(&c, &f).into_iter().map(|s| s.1).collect::<Vec<_>>(),
        ["Low", "Medium", "High", "XHigh"]
    );
    assert!(
        get(
            &c,
            &WorkerEffortView {
                instance_id: "other".into(),
                ..f.clone()
            }
        )
        .is_empty()
    );
    assert!(
        get(
            &c,
            &WorkerEffortView {
                model_id: "not-found".into(),
                ..f.clone()
            }
        )
        .is_empty()
    );
    c.engines[0].models[1].supported_efforts.clear();
    assert!(get(&c, &f).is_empty());
    c.engines[0].admitted = false;
    c.engines[0].models.clear();
    assert!(get(&c, &f).is_empty());
}
#[test]
fn late_read_and_stale_receipt_never_replace_current_authority() {
    let before = fact();
    let after = WorkerEffortView {
        next_effort: Some("high".into()),
        revision: 9,
        ..before.clone()
    };
    assert_eq!(
        projected(&key(), &session(before.clone()), Some(after.clone())),
        Some(after.clone())
    );
    assert_eq!(
        projected(&key(), &session(after.clone()), Some(before.clone())),
        Some(after.clone())
    );
    let other = WorkerEffortView {
        key: "b".repeat(64),
        ..after.clone()
    };
    assert_eq!(
        projected(&key(), &session(before.clone()), Some(other)),
        Some(before.clone())
    );
    for name in [
        "workspaceId",
        "conversationId",
        "sessionId",
        "followUpEpoch",
    ] {
        let mut bad = session(before.clone());
        bad[name] = json!("unrelated");
        assert!(projected(&key(), &bad, Some(after.clone())).is_none());
    }
}

#[component]
fn EffortTest() -> impl IntoElement {
    let theme = signal(FrostTheme::Obsidian);
    let strings = UiStrings::for_locale(Locale::En);
    let session = signal(session(fact()));
    let calls = signal(0u32);
    let receipt = Rc::new(std::cell::RefCell::new(None));
    let queued = receipt.clone();
    let save: Save = Rc::new(move |req| {
        calls.update(|n| *n += 1);
        let n = calls.get_untracked();
        let (tx, rx) = tokio::sync::oneshot::channel();
        assert!(queued.borrow_mut().replace(tx).is_none());
        Box::pin(async move {
            rx.await.unwrap();
            assert_eq!(req.workspace_id, "workspace");
            assert_eq!(req.session_id, "worker-97");
            assert_eq!(req.follow_up_epoch, 3);
            assert_eq!(req.expected_revision, 8);
            assert_eq!(req.expected_key, "a".repeat(64));
            assert_eq!(req.effort, "high");
            if n == 1 {
                return Err("session_state_changed".into());
            }
            Ok(WorkerEffortView {
                revision: 9,
                next_effort: Some(req.effort),
                ..fact()
            })
        })
    });
    let draft = signal(String::new());
    view()
        .w_full()
        .h_full()
        .flex_col()
        .justify_end()
        .child(text(move || format!("calls {}", calls.get())))
        .child(
            peer_pressable(theme, "Deliver receipt", move || {
                receipt
                    .borrow_mut()
                    .take()
                    .unwrap()
                    .send(())
                    .expect("closing the menu cancelled the save");
            })
            .test_id("deliver-effort-receipt")
            .child(text("Deliver receipt")),
        )
        .child(
            nsh_core::element::input()
                .test_id("draft")
                .value(move || draft.get())
                .on_change(move |s: &str| draft.set(s.to_owned())),
        )
        .child(render(
            theme,
            strings,
            key(),
            session,
            Availability {
                visible: computed(|| true),
                editable: computed(|| true),
                saving: signal(false),
            },
            signal(catalog()),
            save,
        ))
}
#[test]
fn worker_effort_picker_commits_only_an_acknowledged_change_and_preserves_the_draft() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<EffortTest>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = size(px(420.), px(436.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.type_text("id:draft", "保留输入").unwrap();
    for (i, label) in ["Retry save", "· Next · High"].into_iter().enumerate() {
        app.press("id:worker-effort-trigger").unwrap();
        app.wait_for("id:worker-effort-menu").unwrap();
        app.wait(std::time::Duration::from_millis(220)).unwrap();
        let b = |id| app.screen().layout(id).unwrap().unwrap().bounds;
        let panel = b("id:worker-effort-menu");
        let button = b("id:worker-effort-trigger");
        assert!(panel.origin.x.0 >= 0. && panel.origin.x.0 + panel.size.width.0 <= 420.);
        assert!(panel.origin.y.0 >= 0. && panel.origin.y + panel.size.height <= button.origin.y);
        assert!(!app.screen().texts().iter().any(|t| *t == "Max"));
        app.press("High").unwrap();
        app.wait_for("Saving…").unwrap();
        // The engine may reply after the entire menu subtree was unmounted.
        app.wait(std::time::Duration::from_millis(350)).unwrap();
        assert!(
            app.screen()
                .layout("id:worker-effort-menu")
                .unwrap()
                .is_none()
        );
        assert!(app.shows("Saving…"));
        app.press("id:deliver-effort-receipt").unwrap();
        app.wait_for(label).unwrap();
        app.wait_for(&format!("calls {}", i + 1)).unwrap();
        app.wait(std::time::Duration::from_millis(225)).unwrap();
        assert_eq!(
            app.screen().input_text("id:draft").unwrap(),
            Some("保留输入")
        );
    }
}

#[component]
fn WorkerComposerTest() -> impl IntoElement {
    let theme = signal(FrostTheme::Paper);
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.locale = "zh-CN".into();
        s.runtime_catalog = catalog()
    });
    provide_context(bridge);
    super::super::matter_composer::provide();
    let run = MatterRunItem {
        run_id: "run-97".into(),
        session_id: key().session,
        worker_conversation_id: key().expected,
        follow_up_epoch: 3,
        executor_kind: "acp".into(),
        state: "running".into(),
        host_status: Some("running".into()),
        ..Default::default()
    };
    let d = MatterDetailSnapshot {
        workspace_id: key().ws,
        matter_id: "m".into(),
        runs: vec![run.clone()],
        ..Default::default()
    };
    let sess = signal(session(fact()));
    let live = super::super::task_workspace::live_status::observe(&d, &run, sess, None);
    view().w_full().h_full().flex_col().justify_end().child(
        super::super::matter_composer::composer(theme, &d, Some((&run, sess, live)), None),
    )
}

#[test]
fn worker_effort_is_in_the_composer_and_only_for_the_worker() {
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<WorkerComposerTest>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = size(px(740.), px(530.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("· 极高").unwrap();
    app.type_text("id:worker-draft", "正在复核").unwrap();
    for width in [740., 540., 426., 740.] {
        app.set_viewport(size(px(width), px(530.))).unwrap();
        app.wait(std::time::Duration::from_millis(50)).unwrap();
        let b = |id| app.screen().layout(id).unwrap().unwrap().bounds;
        let card = b("id:worker-composer-card");
        let button = b("id:worker-effort-trigger");
        let send = b("id:worker-composer-send");
        assert!(
            button.origin.x >= card.origin.x
                && button.origin.y >= card.origin.y
                && button.size.width.0 >= 42.,
            "{width} {button:?} {card:?}"
        );
        assert!(
            button.origin.x + button.size.width <= send.origin.x
                && send.origin.x + send.size.width <= card.origin.x + card.size.width,
            "{width} {button:?} {send:?} {card:?}"
        );
    }
    for mode in ["bot", "note"] {
        app.press(&format!("id:worker-mode-{mode}")).unwrap();
        app.wait(std::time::Duration::from_millis(80)).unwrap();
        assert!(
            app.screen()
                .layout("id:worker-effort-trigger")
                .unwrap()
                .is_none()
        );
        app.press("id:worker-mode-worker").unwrap();
        app.wait_for("id:worker-effort-trigger").unwrap();
        assert_eq!(
            app.screen().input_text("id:worker-draft").unwrap(),
            Some("正在复核")
        );
    }
}
