//! Exercise the real NSH composer and the negotiated typed RPC transport.
//! The peer on the duplex pipe simulates only the reservation and exact read.
use super::*;

#[test]
fn daily_continuation_real_buttons() {
    use crate::state::worker_queue::stop_regression::view_reader;
    use peer_contract::delivery_receipt::{
        CONTINUE_MATTER_WORKER as WRITE, ContinuationReceipt, MatterContinuation,
        READ_MATTER_CONTINUATION as READ,
    };
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    for mode in [
        "positive", "readback", "report", "stale", "mismatch", "lost", "editing",
    ] {
        let (rpc, mut wire) = rt.block_on(view_reader(true, &[WRITE, READ]));
        assert!(rpc.supports_continuation());
        let bridge = RuntimeBridge::new_isolated();
        let target = worker_source(&bridge, false, Some(("registration", "logical-main")));
        let mut inbox = bridge.test_worker();
        {
            let _guard = rt.enter();
            bridge.attach_reader(&rpc);
        }
        bridge.update_snapshot(|s| {
            s.locale = "zh-CN".into();
            s.edits.source.attachment = 1;
            s.edits.source = crate::state_wave4::edits::Source::of(&rpc, s);
            let run = &mut s.matter_details.get_mut("matter").unwrap().runs[0];
            run.state = "settled".into();
            run.host_status = Some("completed".into());
        });
        {
            let snap = bridge.snapshot();
            assert!(snap.edits.source.valid(&rpc, &snap));
            assert!(crate::state::send_check::Origin::capture(&snap, "ws").is_some());
            assert_eq!(
                snap.matter_details.get("matter").unwrap().runs[0].state,
                "settled"
            );
            assert!(target.ready(&snap, &bridge));
        }
        let (_, editor, send) = parts(false);
        let body = "  继续核查附件  ";
        let (seen, mut recv) = tokio::sync::mpsc::unbounded_channel();
        let (release, go) = tokio::sync::oneshot::channel();
        let driver = rt.spawn(async move {
            let mut write = 0;
            let mut read = 0;
            let mut hold = Some(go);
            let mut receipt = None;
            let mut expected = None;
            let mut line = String::new();
            while wire.read_line(&mut line).await.unwrap() != 0 {
                let frame: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let mut response = json!({"jsonrpc":"2.0","id":frame["id"]});
                let params = &frame["params"];
                match frame["method"].as_str().unwrap() {
                    WRITE => {
                        let req: MatterContinuation =
                            serde_json::from_value(params.clone()).unwrap();
                        write += 1;
                        assert_eq!(write, 1);
                        assert!(req.origin.valid());
                        let k = &req.origin.key;
                        expected = Some(json!(k));
                        assert_eq!(k.workspace_id, "ws");
                        assert_eq!(k.matter_id, "matter");
                        assert_eq!(k.session_id, "task-session");
                        assert_eq!(k.run_id, "run");
                        assert_eq!(k.epoch, "0");
                        assert_eq!(req.text, body);
                        let mut ack = ContinuationReceipt {
                            original: req.origin.clone(),
                            reserved_run_id: "physical-next".into(),
                            reserved_epoch: "1".into(),
                            queue_seq: "1".into(),
                        };
                        assert!(ack.matches(k));
                        seen.send("wrote").unwrap();
                        hold.take().unwrap().await.unwrap();
                        match mode {
                            "report" => {
                                response["error"] =
                                    json!({"code":-32602,"message":"worker_report_unconfirmed"})
                            }
                            "stale" => {
                                response["error"] =
                                    json!({"code":-32602,"message":"session_state_changed"})
                            }
                            "readback" | "lost" => {
                                response["error"] =
                                    json!({"code":-32603,"message":"synthetic_lost_ack"})
                            }
                            "mismatch" => {
                                ack.original.key.operation_id.push('x');
                                response["result"] = json!(&ack);
                            }
                            _ => response["result"] = json!(&ack),
                        }
                        receipt = Some(ack);
                    }
                    READ => {
                        read += 1;
                        assert_eq!(read, 1);
                        assert!(matches!(mode, "readback" | "mismatch" | "lost"));
                        let ack = receipt.as_ref().unwrap();
                        assert_eq!(params, expected.as_ref().unwrap());
                        if mode == "lost" {
                            response["error"] = json!({"code":-32603,"message":"notfound"})
                        } else {
                            response["result"] = json!(&ack);
                        }
                    }
                    "worker.queue.list" => {
                        response["error"] = json!({"code":-32603,"message":"not_part_of_test"})
                    }
                    m => panic!("unexpected method {m}"),
                }
                wire.write_all(format!("{response}\n").as_bytes())
                    .await
                    .unwrap();
                if matches!(frame["method"].as_str(), Some(WRITE | READ))
                    && write == 1
                    && (read == 1 || !matches!(mode, "readback" | "mismatch" | "lost"))
                {
                    seen.send("replied").unwrap();
                }
            }
        });
        let mut app = mount(&bridge, false);
        app.type_text(editor, body).unwrap();
        app.wait_for(send).unwrap();
        if mode == "readback" {
            app.press_key("Enter").unwrap()
        } else {
            app.press(send).unwrap()
        }
        for _ in 0..80 {
            app.wait(std::time::Duration::from_millis(15)).unwrap();
            if !recv.is_empty() {
                break;
            }
        }
        assert_eq!(
            recv.try_recv().ok(),
            Some("wrote"),
            "mode {mode}, screen {:?}",
            app.screen().input_text(editor).unwrap()
        );
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(body));
        if mode == "editing" {
            app.type_text(editor, "明天再做").unwrap();
        }
        let before = app
            .screen()
            .input_text(editor)
            .unwrap()
            .unwrap()
            .to_string();
        if mode == "editing" {
            assert!(before.contains("明天再做"));
        }
        release.send(()).unwrap();
        for _ in 0..80 {
            app.wait(std::time::Duration::from_millis(15)).unwrap();
            if !recv.is_empty() {
                break;
            }
        }
        assert_eq!(recv.try_recv().ok(), Some("replied"));
        app.wait(std::time::Duration::from_millis(190)).unwrap();
        let good = matches!(mode, "positive" | "readback");
        assert_eq!(
            app.screen().input_text(editor).unwrap(),
            Some(if good { "" } else { before.as_str() }),
            "{mode}"
        );
        if mode == "report" {
            assert!(app.shows("上一轮汇报尚未核清。请先查看任务记录，草稿已保留。"))
        }
        if mode == "stale" {
            assert!(app.shows("线程状态已变化。请查看最新一轮，草稿已保留。"))
        }
        let mut refreshed = 0;
        while let Ok(command) = inbox.try_recv() {
            if let crate::state::AppCommand::LoadMatterDetail {
                workspace_id,
                matter_id,
            } = command
            {
                assert_eq!(workspace_id, "ws");
                assert_eq!(matter_id, "matter");
                refreshed += 1;
            }
        }
        if good {
            assert_eq!(refreshed, 1)
        }
        assert!(!driver.is_finished());
        assert!(recv.is_empty());
        driver.abort();
    }
}
