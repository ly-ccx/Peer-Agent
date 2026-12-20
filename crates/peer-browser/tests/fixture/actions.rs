use super::*;
use crate::action::{Action, ActionTarget};
use crate::observation::Observation;
use crate::wait::Condition;

fn reference<'a>(obs: &'a Observation, name: &str) -> ActionTarget<'a> {
    let mut refs = obs
        .text
        .lines()
        .filter(|s| s.contains(name) && s.contains("@e"));
    let hit = refs
        .next()
        .unwrap_or_else(|| panic!("missing {name} in {}", obs.text));
    assert!(refs.next().is_none());
    ActionTarget {
        handle: hit.split_whitespace().last().unwrap(),
        revision: obs.snapshot_rev,
        grant_generation: 1,
    }
}

#[tokio::test]
#[ignore = "one real Chromium request with delayed response headers"]
async fn navigation_keeps_the_original_receipt_until_the_document_deadline() {
    let site = fixture::Fixture::start("127.0.0.1", None).await.unwrap();
    let home = tempfile::tempdir().unwrap();
    let manager = TargetManager::default();
    let owner = Owner {
        bot: "slow-response".into(),
        conversation: "main".into(),
        target_key: "page".into(),
    };
    let stop = CancellationToken::new();
    let target = manager
        .open(
            home.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &stop,
        )
        .await
        .unwrap();
    target
        .bind_admission(
            &owner,
            Arc::new(FixtureAccess {
                owner: owner.clone(),
                origins: [
                    ("127.0.0.1".into(), site.port),
                    ("localhost".into(), site.port),
                ],
            }),
        )
        .unwrap();
    let result = target
        .supervisor
        .navigate(&format!("{}/slow-navigation", site.origin), &stop)
        .await;
    let count = site
        .paths()
        .iter()
        .filter(|p| p.as_str() == "/slow-navigation")
        .count();
    manager.close(&owner).await.unwrap();
    site.close().await;
    assert_eq!(count, 1);
    assert_eq!(result, Ok(()));
}

#[tokio::test]
#[ignore = "uses two isolated loopback origins and an installed real Chromium"]
async fn real_oopif_input_checks_parent_masks_and_partial_hits() {
    qualify_oopif_input(TargetManager::default(), None).await;
    qualify_oopif_input(TargetManager::strict_hidpi_fixture(), Some(2)).await;
}

async fn qualify_oopif_input(manager: TargetManager, dpr: Option<u32>) {
    let child = fixture::Fixture::start("localhost", None).await.unwrap();
    let page = fixture::Fixture::start("127.0.0.1", Some(child.origin.clone()))
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let owner = Owner {
        bot: "input-test".into(),
        conversation: "dispatch".into(),
        target_key: "page".into(),
    };
    let cancel = CancellationToken::new();
    let t = manager
        .open(
            root.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &cancel,
        )
        .await
        .unwrap();
    t.bind_admission(
        &owner,
        Arc::new(FixtureAccess {
            owner: owner.clone(),
            origins: [
                ("127.0.0.1".into(), page.port),
                ("localhost".into(), child.port),
            ],
        }),
    )
    .unwrap();
    t.supervisor
        .navigate(&format!("{}/interaction", page.origin), &cancel)
        .await
        .unwrap();
    t.wait_for(
        Condition::Text {
            value: "Child target",
            visible: true,
        },
        None,
        1,
        Duration::from_secs(3),
        &cancel,
    )
    .await
    .unwrap();
    let frames = t.frames(&cancel).await.unwrap();
    let main = &frames
        .iter()
        .find(|f| f.url.ends_with("/interaction"))
        .unwrap()
        .target;
    let nested = &frames
        .iter()
        .find(|f| f.url.ends_with("/controls"))
        .unwrap()
        .target;
    assert_ne!(main, nested);
    let actual_dpr = evaluate(&t, nested, "devicePixelRatio", &cancel).await;
    if let Some(dpr) = dpr {
        assert_eq!(actual_dpr, dpr);
    }
    println!(
        "OOPIF input DPR {actual_dpr}, strict isolation fixture {}",
        dpr.is_some()
    );
    for i in 0..10 {
        let zoom = [1.0, 1.25, 1.5, 2.0][i % 4];
        evaluate(&t,nested,&format!("document.documentElement.style.zoom={zoom}; document.querySelector('#scroll').scrollTop=16; true"),&cancel).await;
        let obs = t.observe(1, None, &cancel).await.unwrap();
        t.act(
            reference(&obs, "Child target"),
            Action::Click,
            false,
            &cancel,
        )
        .await
        .unwrap();
        t.act(
            reference(&obs, "Child target"),
            Action::Key("ArrowRight"),
            false,
            &cancel,
        )
        .await
        .unwrap();
        let local = evaluate(
            &t,
            nested,
            "(()=>{const b=hit.getBoundingClientRect();return [b.x+b.width/2,b.y+b.height/2]})()",
            &cancel,
        )
        .await;
        let frame=evaluate(&t,main,"(()=>{const b=document.querySelector('iframe').getBoundingClientRect();return [b.x,b.y]})()",&cancel).await;
        let physical = |axis: usize| {
            ((frame[axis].as_f64().unwrap() + local[axis].as_f64().unwrap())
                * actual_dpr.as_f64().unwrap())
            .round() as u32
        };
        let capture = t.screenshot(&cancel).await.unwrap();
        let raw = image::load_from_memory(&capture.raw).unwrap().to_rgb8();
        assert_eq!(raw.get_pixel(physical(0), physical(1)).0, [23, 157, 113]);
        assert!(capture.sensitive_surface);
        let masked = image::load_from_memory(&capture.model).unwrap().to_rgba8();
        let model_point = |axis: usize| {
            ((frame[axis].as_f64().unwrap() + local[axis].as_f64().unwrap())
                * capture.output_scale[axis])
                .round() as u32
        };
        assert_eq!(
            masked.get_pixel(model_point(0), model_point(1)).0,
            [0, 0, 0, 255]
        );
    }
    assert_eq!(
        evaluate(&t, nested, "window.keys", &cancel).await,
        json!(vec!["ArrowRight"; 10])
    );
    assert_eq!(
        evaluate(&t, nested, "window.events", &cancel).await,
        json!(vec![[0, 0]; 10])
    );
    let obs = t.observe(1, None, &cancel).await.unwrap();
    t.act(
        reference(&obs, "Partial button"),
        Action::Hover,
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(evaluate(&t, main, "counts.hot", &cancel).await, 0);
    t.act(
        reference(&obs, "Partial button"),
        Action::Click,
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(
        evaluate(&t, main, "[counts.hot,counts.cover,counts.repeat]", &cancel).await,
        json!([1, 0, 0])
    );
    evaluate(&t, main, "coverChild();true", &cancel).await;
    let denied = t
        .act(
            reference(&obs, "Child target"),
            Action::Click,
            false,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(denied, BrowserError::UnstableOrObstructed);
    assert_eq!(evaluate(&t, nested, "events.length", &cancel).await, 10);
    assert_eq!(evaluate(&t, main, "counts.childMask", &cancel).await, 0);
    evaluate(
        &t,
        main,
        "replace.replaceWith(replace.cloneNode(true));true",
        &cancel,
    )
    .await;
    assert_eq!(
        t.act(
            reference(&obs, "Replaceable"),
            Action::Click,
            false,
            &cancel
        )
        .await
        .unwrap_err(),
        BrowserError::StaleElementRef
    );
    let new = t.observe(1, None, &cancel).await.unwrap();
    t.act(
        reference(&new, "\"Notes\""),
        Action::Type("中文"),
        false,
        &cancel,
    )
    .await
    .unwrap();
    t.act(
        reference(&new, "\"Notes\""),
        Action::Key(if cfg!(target_os = "macos") {
            "Meta+a"
        } else {
            "Control+a"
        }),
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(
        evaluate(
            &t,
            main,
            "[notes.value,notes.selectionStart,notes.selectionEnd]",
            &cancel
        )
        .await,
        json!(["中文", 0, 2])
    );
    let from = reference(&new, "Partial button");
    assert_eq!(
        t.act(
            from,
            Action::Drag {
                destination: reference(&new, "Child target").handle
            },
            false,
            &cancel
        )
        .await
        .unwrap_err(),
        BrowserError::UnsupportedCapability
    );
    manager.close(&owner).await.unwrap();
    page.close().await;
    child.close().await;
}

#[tokio::test]
#[ignore = "requires an installed isolated Chromium"]
async fn native_dialog_decisions_remain_bound_while_the_page_is_blocked() {
    let site = fixture::Fixture::start("127.0.0.1", None).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let manager = TargetManager::default();
    let owner = Owner {
        bot: "dialog-test".into(),
        conversation: "modal".into(),
        target_key: "page".into(),
    };
    let c = CancellationToken::new();
    let target = manager
        .open(
            root.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &c,
        )
        .await
        .unwrap();
    target
        .bind_admission(
            &owner,
            Arc::new(FixtureAccess {
                owner: owner.clone(),
                origins: [
                    ("127.0.0.1".into(), site.port),
                    ("localhost".into(), site.port),
                ],
            }),
        )
        .unwrap();
    target
        .supervisor
        .navigate(&format!("{}/controls", site.origin), &c)
        .await
        .unwrap();
    let main = target
        .supervisor
        .documents()
        .unwrap()
        .into_iter()
        .find(|d| d.main)
        .unwrap()
        .target;
    let default = "private-fixture-default";
    let typed = "private-fixture-input";
    let mut previous = String::new();
    for (kind, expr, accept, input, expected) in [
        (
            "alert",
            "alert('private-fixture-message');true",
            false,
            None,
            json!(true),
        ),
        (
            "confirm",
            "confirm('private-fixture-message')",
            false,
            None,
            json!(false),
        ),
        (
            "prompt",
            "prompt('private-fixture-message','private-fixture-default')",
            true,
            Some(typed),
            json!(typed),
        ),
    ] {
        let blocked = command(
            &target.transport,
            &main,
            Method::Evaluate,
            json!({
                "expression":expr,"returnByValue":true,"userGesture":true
            }),
            &c,
        );
        let decide = async {
            let notice = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if let Some(n) = target.supervisor.pending_dialog().await.unwrap() {
                        break n;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(notice.kind, kind);
            let observed = target.observe(1, None, &c).await.unwrap();
            let safe = serde_json::to_string(&observed).unwrap();
            assert!(safe.contains(kind));
            for secret in [default, typed, "private-fixture-message"] {
                assert!(!safe.contains(secret));
            }
            assert_eq!(
                target.supervisor.dialog(&previous, true, None, &c).await,
                Err(BrowserError::StaleElementRef)
            );
            assert!(target.supervisor.pending_dialog().await.unwrap().is_some());
            target
                .supervisor
                .dialog(&notice.dialog_id, accept, input, &c)
                .await
                .unwrap();
            notice.dialog_id
        };
        let (blocked, id) = tokio::join!(blocked, decide);
        assert_eq!(blocked.unwrap()["result"]["value"], expected);
        previous = id;
    }
    evaluate(
        &target,
        &main,
        "hit.onclick=()=>{window.accepted=confirm('Shipment?')};true",
        &c,
    )
    .await;
    let observation = target.observe(1, None, &c).await.unwrap();
    let click = target.act(
        reference(&observation, "Child target"),
        Action::Click,
        false,
        &c,
    );
    tokio::pin!(click);
    let before_decision = tokio::time::timeout(Duration::from_millis(500), &mut click).await;
    let returned = before_decision.is_ok();
    let pending = target.supervisor.pending_dialog().await.unwrap().unwrap();
    target
        .supervisor
        .dialog(&pending.dialog_id, false, None, &c)
        .await
        .unwrap();
    match before_decision {
        Ok(outcome) => outcome.unwrap(),
        Err(_) => click.await.unwrap(),
    };
    assert_eq!(
        evaluate(&target, &main, "window.accepted", &c).await,
        json!(false)
    );
    println!("semantic action returned before dialog decision: {returned}");
    command(&target.transport,&main,Method::Evaluate,json!({
        "expression":"window.onbeforeunload = e => { e.preventDefault(); e.returnValue=''; };true",
        "returnByValue":true,"userGesture":true
    }),&c).await.unwrap();
    let other = format!("{}/receipt", site.origin);
    // Chromium can fetch a destination before the guarded old document yields;
    // only a committed replacement is evidence that the dialog was accepted.
    let _ = target.supervisor.navigate(&other, &c).await;
    assert!(
        target
            .supervisor
            .documents()
            .unwrap()
            .iter()
            .any(|d| d.main && d.url.ends_with("/controls"))
    );
    assert!(target.supervisor.pending_dialog().await.unwrap().is_none());
    manager.close(&owner).await.unwrap();
    site.close().await;
    assert!(
        !returned,
        "synchronous fixture must retain the physical write until the separate decision"
    );
}

#[tokio::test]
#[ignore = "release engine-only timing on two real local origins"]
async fn engine_action_latency_samples() {
    engine_latency_samples(true).await;
}

#[tokio::test]
#[ignore = "release engine-only timing on a model-eligible single-origin screenshot"]
async fn engine_single_origin_latency_samples() {
    engine_latency_samples(false).await;
}

async fn engine_latency_samples(include_child: bool) {
    let child = fixture::Fixture::start("localhost", None).await.unwrap();
    let page = fixture::Fixture::start("127.0.0.1", include_child.then(|| child.origin.clone()))
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let manager = TargetManager::default();
    let owner = Owner {
        bot: "samples".into(),
        conversation: "engine".into(),
        target_key: "page".into(),
    };
    let c = CancellationToken::new();
    let target = manager
        .open(
            root.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &c,
        )
        .await
        .unwrap();
    target
        .bind_admission(
            &owner,
            Arc::new(FixtureAccess {
                owner: owner.clone(),
                origins: [
                    ("127.0.0.1".into(), page.port),
                    ("localhost".into(), child.port),
                ],
            }),
        )
        .unwrap();
    target
        .supervisor
        .navigate(&format!("{}/sampling", page.origin), &c)
        .await
        .unwrap();
    let mut samples = Vec::new();
    for n in 0..30 {
        let start = Instant::now();
        let obs = target.observe(1, None, &c).await.unwrap();
        let mut sample = json!({"observe_us":start.elapsed().as_micros()});
        assert_eq!(obs.text.contains("Compare delivery"), include_child);
        for (key, label, action) in [
            ("hover_us", "Collect receipt", Action::Hover),
            ("click_us", "Collect receipt", Action::Click),
            ("type_us", "Notes", Action::Type("甲")),
        ] {
            let start = Instant::now();
            target
                .act(reference(&obs, label), action, false, &c)
                .await
                .unwrap();
            sample[key] = json!(start.elapsed().as_micros());
        }
        let start = Instant::now();
        target
            .scroll_viewport(0, if n % 2 == 0 { 1 } else { -1 }, &c)
            .await
            .unwrap();
        sample["scroll_us"] = json!(start.elapsed().as_micros());
        let start = Instant::now();
        let picture = target.screenshot(&c).await.unwrap();
        sample["screenshot_us"] = json!(start.elapsed().as_micros());
        sample["masked_encoded_bytes"] = json!(picture.model.len());
        assert_eq!(picture.sensitive_surface, include_child);
        assert!(!picture.model.is_empty() && picture.model.len() <= 256 * 1024);
        samples.push(sample);
    }
    println!("engine_samples={}", json!(samples));
    manager.close(&owner).await.unwrap();
    child.close().await;
    page.close().await;
}

#[tokio::test]
#[ignore = "real managed Chromium with same-process nested documents"]
async fn stable_input_does_not_dispatch_after_hidden_replaced_or_detached_nodes() {
    let page = fixture::Fixture::start("127.0.0.1", None).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let manager = TargetManager::default();
    let owner = Owner {
        bot: "fixture".into(),
        conversation: "stability".into(),
        target_key: "page".into(),
    };
    let c = CancellationToken::new();
    let target = manager
        .open(
            root.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &c,
        )
        .await
        .unwrap();
    target
        .bind_admission(
            &owner,
            Arc::new(FixtureAccess {
                owner: owner.clone(),
                origins: [
                    ("127.0.0.1".into(), page.port),
                    ("localhost".into(), page.port),
                ],
            }),
        )
        .unwrap();
    let url = format!("{}/stability", page.origin);
    target.supervisor.navigate(&url, &c).await.unwrap();
    target
        .wait_for(
            Condition::Text {
                value: "Nested leaf",
                visible: true,
            },
            None,
            1,
            Duration::from_secs(3),
            &c,
        )
        .await
        .unwrap();
    let frames = target.frames(&c).await.unwrap();
    let main = &frames.iter().find(|f| f.url == url).unwrap().target;
    assert_eq!(frames.len(), 3);
    assert!(frames.iter().all(|f| &f.target == main));
    let obs = target.observe(1, None, &c).await.unwrap();
    let leaf = reference(&obs, "Nested leaf");
    assert!(
        obs.text
            .lines()
            .any(|l| l.starts_with("[f2]") && l.contains("Nested leaf"))
    );
    for change in [
        "guard.disabled=true",
        "guard.disabled=false; guard.hidden=true",
        "guard.hidden=false; animateControl()",
    ] {
        evaluate(&target, main, &format!("{change};true"), &c).await;
        let error = target
            .act(reference(&obs, "Guarded item"), Action::Click, false, &c)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            BrowserError::UnstableOrObstructed | BrowserError::StaleElementRef
        ));
    }
    assert_eq!(
        evaluate(
            &target,
            main,
            "cancelAnimationFrame(stepId); counts.guard",
            &c
        )
        .await,
        0
    );
    evaluate(
        &target,
        main,
        "setTimeout(()=>lazy.hidden=false,300);true",
        &c,
    )
    .await;
    target
        .wait_for(
            Condition::Selector {
                value: "#lazy",
                visible: true,
            },
            None,
            1,
            Duration::from_secs(3),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(
        target
            .wait_for(
                Condition::Selector {
                    value: "#absent",
                    visible: true
                },
                None,
                1,
                Duration::from_millis(100),
                &c
            )
            .await,
        Err(BrowserError::Timeout)
    );
    let stopping = CancellationToken::new();
    let wait = target.wait_for(
        Condition::Selector {
            value: "#absent",
            visible: true,
        },
        None,
        1,
        Duration::from_secs(2),
        &stopping,
    );
    let (outcome, _) = tokio::join!(wait, async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        stopping.cancel()
    });
    assert_eq!(outcome, Err(BrowserError::Cancelled));
    let state = target
        .act(
            reference(&obs, "Route list"),
            Action::Scroll { x: 0, y: 33 },
            false,
            &c,
        )
        .await
        .unwrap();
    assert_eq!(state, json!({"before":[0,0],"after":[0,33]}));
    target
        .act(
            reference(&obs, "Start move"),
            Action::Drag {
                destination: reference(&obs, "End move").handle,
            },
            false,
            &c,
        )
        .await
        .unwrap();
    assert_eq!(
        evaluate(&target, main, "[counts.down,counts.up]", &c).await,
        json!([1, 1])
    );
    evaluate(&target, main, "nested.remove();true", &c).await;
    assert_eq!(
        target.act(leaf, Action::Click, false, &c).await,
        Err(BrowserError::StaleElementRef)
    );
    let fresh = target.observe(1, None, &c).await.unwrap();
    target.supervisor.navigate(&url, &c).await.unwrap();
    assert_eq!(
        target
            .act(reference(&fresh, "Start move"), Action::Click, false, &c)
            .await,
        Err(BrowserError::StaleElementRef)
    );
    let before_zoom = target.observe(1, None, &c).await.unwrap();
    evaluate(
        &target,
        main,
        "document.documentElement.style.zoom=1.25; true",
        &c,
    )
    .await;
    assert_eq!(
        target
            .act(
                reference(&before_zoom, "Guarded item"),
                Action::Click,
                false,
                &c
            )
            .await,
        Err(BrowserError::StaleElementRef)
    );
    let after_zoom = target.observe(1, None, &c).await.unwrap();
    let stale_grant = ActionTarget {
        grant_generation: 2,
        ..reference(&after_zoom, "Guarded item")
    };
    assert_eq!(
        target.act(stale_grant, Action::Click, false, &c).await,
        Err(BrowserError::StaleElementRef)
    );
    assert_eq!(evaluate(&target, main, "counts.guard", &c).await, 0);
    let transfer_cancel = CancellationToken::new();
    let partial = format!("{}/partial-transfer", page.origin);
    let capture = target.download(&partial, &transfer_cancel);
    let withdraw = async {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !page.paths().iter().any(|p| p == "/partial-transfer") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        transfer_cancel.cancel();
    };
    let (result, _) = tokio::join!(capture, withdraw);
    assert!(matches!(
        result,
        Err(BrowserError::Cancelled | BrowserError::Unknown)
    ));
    let profile = root.path().join(target.profile_id());
    assert!(std::fs::read_dir(profile).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("download-")
    }));
    manager.close(&owner).await.unwrap();
    let other = Owner {
        bot: "other-fixture".into(),
        conversation: "other-conversation".into(),
        target_key: "page".into(),
    };
    let next = manager
        .open(
            root.path(),
            other.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &c,
        )
        .await
        .unwrap();
    next.bind_admission(
        &other,
        Arc::new(FixtureAccess {
            owner: other.clone(),
            origins: [
                ("127.0.0.1".into(), page.port),
                ("localhost".into(), page.port),
            ],
        }),
    )
    .unwrap();
    next.supervisor.navigate(&url, &c).await.unwrap();
    let second = next.observe(1, None, &c).await.unwrap();
    assert_ne!(second.snapshot_rev, obs.snapshot_rev);
    assert_eq!(
        next.act(reference(&obs, "Guarded item"), Action::Click, false, &c)
            .await,
        Err(BrowserError::StaleElementRef)
    );
    manager.close(&other).await.unwrap();
    page.close().await;
}
