//! Manual, signed, offline app check. Only the host used by this check embeds
//! nsh_testing. No command-line automation surface is linked into the product.
#![forbid(unsafe_code)]

#[cfg(not(all(target_os = "macos", feature = "local-selftest")))]
fn main() {
    eprintln!("requires the signed macOS local-selftest build");
}

#[cfg(all(target_os = "macos", feature = "local-selftest"))]
#[path = "../src/platform/macos/selftest.rs"]
mod isolated;

#[cfg(all(target_os = "macos", feature = "local-selftest"))]
fn main() {
    isolated::prepare().expect("signed isolated test");
    use nsh_core::{
        geometry::{Size, px},
        platform::Os,
        prelude::*,
    };
    use peer_desktop_nsh::{
        state::{RuntimeBridge, ShellViewMode, worker_queue::QueueTargetKey},
        ui::shell::{ShellProps, peer_shell},
    };
    use std::time::{Duration, Instant};

    #[component]
    fn TestShell() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_work_panel_open: false,
            subscribe_bridge: true,
            ..Default::default()
        })
    }
    let bridge = RuntimeBridge::global();
    bridge.start_core_worker();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let start = Instant::now();
        let ws = loop {
            let s = bridge.snapshot();
            if let Some(b) = s.bots.iter().find(|b| b.is_global())
                && s.ready
                && s.connected
                && s.capture_input_source(&b.workspace_id).is_some()
            {
                break b.workspace_id.clone();
            }
            assert!(
                start.elapsed() < Duration::from_secs(22),
                "start ready={} connected={} bots={} error={:?}",
                s.ready,
                s.connected,
                s.bots.len(),
                s.last_error
            );
            std::thread::sleep(Duration::from_millis(30));
        };
        let s = bridge.snapshot();
        assert_eq!(s.active_view_mode, ShellViewMode::Main);
        assert!(s.edits.source.attachment > 0, "first live queue attachment");

        eprintln!("signed Core connected, first bot and conversation bound, main chat ready");
        let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<TestShell>());
        cfg.environment.os = Os::MacOs;
        cfg.viewport = Size::new(px(1280.0), px(860.0));
        cfg.environment.reduce_motion = true;
        let mut ui = nsh_testing::Headless::start(cfg).unwrap();
        ui.first_render().unwrap();
        let edit = "id:message-editor";
        let send = "id:composer-send";
        let stop = "id:composer-stop";
        let until = |ui: &mut nsh_testing::Headless,
                     what: &str,
                     condition: &dyn Fn(&nsh_testing::Headless) -> bool| {
            let t = Instant::now();
            while !condition(ui) {
                if t.elapsed() > Duration::from_secs(14) {
                    let s = bridge.snapshot();
                    let c = &s.conversations[&ws];
                    let q = bridge.worker_queues.get(&QueueTargetKey::main_chat(
                        ws.clone(),
                        c.logical_conversation_id.clone(),
                    ));
                    eprintln!(
                        "catalog={:?} errors={:?}",
                        s.runtime_catalog
                            .engines
                            .iter()
                            .map(|e| (&e.kind, e.models.len()))
                            .collect::<Vec<_>>(),
                        s.settings_domain_errors.keys().collect::<Vec<_>>()
                    );
                    eprintln!(
                        "host activating={} host_error={:?} status={:?} chat={:?} command={:?} delivery={:?}",
                        s.host_activating,
                        s.host_error,
                        s.host_status,
                        s.chat_error.as_ref().map(|(_, e)| e),
                        s.command_error,
                        c.messages
                            .iter()
                            .map(|m| &m.delivery_state)
                            .collect::<Vec<_>>()
                    );
                    eprintln!(
                        "rendered {:?}",
                        ui.screen().texts().into_iter().take(48).collect::<Vec<_>>()
                    );
                    panic!(
                        "{what} ready={} live={} messages={} err={:?} phase={:?} reason={:?} queue={} send={} stop={} edit={:?}",
                        s.ready,
                        c.live_turn.is_some(),
                        c.messages.len(),
                        s.last_error,
                        q.slot_phase,
                        q.drain_pause_reason,
                        q.items.len(),
                        ui.screen().matches(send).unwrap(),
                        ui.screen().matches(stop).unwrap(),
                        ui.screen().input_text(edit)
                    );
                }
                ui.wait(Duration::from_millis(24)).unwrap();
            }
            eprintln!("OK {what}");
        };
        ui.wait_for(edit).unwrap();
        until(&mut ui, "offline catalog visible without login", &|a| {
            let s = bridge.snapshot();
            s.runtime_catalog.engines.iter().any(|e| {
                e.kind == "peer"
                    && e.models
                        .iter()
                        .any(|m| m.label == "R46 本机模拟" && m.entry_id.is_none())
            }) && a.screen().texts().contains(&"R46 本机模拟")
                && !a
                    .screen()
                    .matches("id:conversation-zero-brain-pill")
                    .unwrap()
        });
        ui.type_text(edit, "排队").unwrap();
        ui.wait_for(send).unwrap();
        ui.press(send).unwrap();
        until(&mut ui, "first turn streams and clears", &|a| {
            a.screen().matches(stop).unwrap()
                && a.screen().input_text(edit).unwrap() == Some("")
                && bridge.snapshot().conversations[&ws]
                    .messages
                    .iter()
                    .any(|m| m.streaming && m.content.contains("本机模拟"))
        });
        let first = bridge.snapshot();
        let c = &first.conversations[&ws];
        let turn = c.live_turn.as_ref().unwrap().turn_id.clone();
        let key = QueueTargetKey::main_chat(ws.clone(), c.logical_conversation_id.clone());
        let queue = || bridge.worker_queues.get(&key);
        until(&mut ui, "authoritative queue ready", &|_| {
            queue().has_authoritative_projection() && queue().is_turn_active()
        });
        let host = std::env::current_exe().unwrap();
        let samples = host.ancestors().nth(4).unwrap().join("自测素材");
        let mut images = Vec::new();
        let mut expected = nsh_core::PasteEvent::new("");
        for folder in ["A", "B"] {
            let path = samples.join(folder).join("same.png");
            let mut paste = nsh_core::PasteEvent::new("");
            paste.uris.push(path.to_str().unwrap().to_owned());
            images.push(paste);
            expected.files.push(nsh_core::PastedFile::new(
                "same.png",
                "image/png",
                std::fs::read(path).unwrap(),
            ));
        }
        let (original, _) = peer_desktop_nsh::ui::composer::attachments::attachments_from_paste(
            &expected, "expected",
        );
        assert_eq!(original.len(), 2);
        assert_ne!(original[0].data_url, original[1].data_url);
        for (i, text) in ["甲", "乙", "丙", "丁"].into_iter().enumerate() {
            if i == 3 {
                for image in &images {
                    ui.paste(edit, image).unwrap();
                    ui.wait(Duration::from_millis(350)).unwrap();
                }
            }
            ui.type_text(edit, text).unwrap();
            ui.wait_for(send).unwrap();
            if i == 0 {
                ui.press_key("Enter").unwrap()
            } else {
                ui.press(send).unwrap()
            }
            until(
                &mut ui,
                "queued and cleared after confirmed custody",
                &|a| {
                    let q = queue();
                    q.has_authoritative_projection()
                        && q.is_turn_active()
                        && q.items.len() == i + 1
                        && a.screen().matches(&format!("id:queued-row-{i}")).unwrap()
                        && a.screen().input_text(edit).unwrap() == Some("")
                },
            );
            let state = queue();
            assert_eq!(state.items[i].full_text, text);
            if i == 3 {
                assert_eq!(state.items[i].attachments.len(), 2);
                for (a, b) in state.items[i].attachments.iter().zip(&original) {
                    assert_eq!(a.data_url, b.data_url);
                }
            }
            let s = bridge.snapshot();
            assert_eq!(
                s.conversations[&ws].live_turn.as_ref().unwrap().turn_id,
                turn
            );
            assert!(
                !s.conversations[&ws]
                    .messages
                    .iter()
                    .any(|m| m.content == text)
            );
        }
        // A worker can publish a newer list before the editor renders it.
        // Index 2 is C, B and D in three different frames. Inspect the
        // displayed order as well as the actor projection before each click.
        let displayed = |a: &nsh_testing::Headless, expected: &[&str]| {
            a.screen()
                .texts()
                .into_iter()
                .filter(|s| ["甲", "乙", "丙", "丁"].contains(s))
                .eq(expected.iter().copied())
        };
        until(&mut ui, "four original rows", &|a| {
            displayed(a, &["甲", "乙", "丙", "丁"])
        });
        ui.press("id:queued-row-2-send-now").unwrap();
        until(&mut ui, "prioritize C, never interrupt", &|a| {
            displayed(a, &["丙", "甲", "乙", "丁"])
                && queue().items.first().is_some_and(|i| i.full_text == "丙")
        });
        ui.wait_for("id:queued-row-2-delete").unwrap();
        ui.press("id:queued-row-2-delete").unwrap();
        until(&mut ui, "remove B only", &|a| {
            displayed(a, &["丙", "甲", "丁"])
                && !a.screen().matches("id:queued-row-3").unwrap()
                && queue()
                    .items
                    .iter()
                    .map(|i| i.full_text.as_str())
                    .eq(["丙", "甲", "丁"])
        });
        ui.wait_for("id:queued-row-2-edit").unwrap();
        ui.press("id:queued-row-2-edit").unwrap();
        until(&mut ui, "return D to original editor", &|a| {
            queue().items.len() == 2 && a.screen().input_text(edit).unwrap() == Some("丁")
        });
        ui.type_text(edit, "改").unwrap();
        let edited = ui.screen().input_text(edit).unwrap().unwrap().to_owned();
        assert!(matches!(edited.as_str(), "丁改" | "改丁"));
        ui.wait_for(send).unwrap();
        ui.press(send).unwrap();
        until(&mut ui, "return both ordered images to queue", &|a| {
            queue().items.len() == 3 && a.screen().input_text(edit).unwrap() == Some("")
        });
        let q = queue();
        assert_eq!(q.items[2].full_text, edited);
        assert_eq!(q.items[2].attachments.len(), 2);
        for (a, b) in q.items[2].attachments.iter().zip(&original) {
            assert_eq!(a.data_url, b.data_url);
        }
        ui.press(stop).unwrap();
        until(&mut ui, "stop retains queue and offers resume", &|a| {
            queue().is_paused() && a.screen().matches("id:queued-messages-resume").unwrap()
        });
        ui.press("id:queued-messages-resume").unwrap();
        until(&mut ui, "resume selects promoted C once", &|_| {
            let s = bridge.snapshot();
            let c = &s.conversations[&ws];
            c.live_turn.as_ref().is_some_and(|n| n.turn_id != turn)
                && c.messages.iter().filter(|m| m.content == "丙").count() == 1
        });
        for want in ["甲", edited.as_str()] {
            until(&mut ui, "next original delivered automatically", &|_| {
                let s = bridge.snapshot();
                s.conversations[&ws]
                    .messages
                    .iter()
                    .any(|m| m.content == want)
            });
        }
        until(
            &mut ui,
            "two images reached last turn and queue drained",
            &|a| {
                let q = queue();
                q.has_authoritative_projection()
                    && q.items.is_empty()
                    && !q.is_turn_active()
                    && !q.is_paused()
                    && a.screen()
                        .texts()
                        .iter()
                        .any(|t| t.contains("本轮输入中有 2 张图片"))
            },
        );
        let s = bridge.snapshot();
        let inputs: Vec<_> = s.conversations[&ws]
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .filter(|t| ["甲", "乙", "丙", "丁", edited.as_str()].contains(t))
            .collect();
        assert_eq!(inputs, ["丙", "甲", edited.as_str()]);
        eprintln!("signed self-test queue checks passed");
    }));
    bridge.shutdown_blocking(true, Duration::from_secs(4));
    if let Err(e) = result {
        std::panic::resume_unwind(e)
    }
}
