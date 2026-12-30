//! Isolated offscreen capture data. Never written into a user conversation.
use serde_json::{Value, json};
pub(crate) fn suite(suffix: &str) -> bool {
    crate::ui::surface_effects::capture()
        && std::env::var("PEER_NSH_CAPTURE_SUITE").is_ok_and(|v| {
            ((suffix.starts_with("r35-")
                || suffix.starts_with("r36-")
                || suffix.starts_with("r37-")
                || suffix.starts_with("r38-")
                || suffix.starts_with("r41-"))
                && (v == suffix
                    || suffix == "r38-subagent-model-effort-local-time"
                        && matches!(
                            v.as_str(),
                            "r39-regression-subagent-and-timeline"
                                | "r44-native-task-workspace-siblings"
                                | "r45-native-task-workspace-siblings"
                        )))
                || (matches!(suffix, "r45g-subworker-followup-and-queue" | "r46-worker-claim-unconfirmed")
                    && v == suffix)
                || (suffix == "task-workspace-completed-delivery"
                    && matches!(
                        v.as_str(),
                        "r44-native-task-workspace-siblings" | "r45-native-task-workspace-siblings"
                    ))
                || v == format!("r34-{suffix}")
                || v == format!("r28-{suffix}")
                || v == format!("r29-{suffix}")
        })
}
pub(super) fn worker_with_tail() -> (Value, Value, Value) {
    if suite("r41-subagent-cancelled-dedup-and-short-sha")
        || suite("r41-subagent-awaiting-outcome-parity")
    {
        let awaiting = suite("r41-subagent-awaiting-outcome-parity");
        let mut parts = Vec::new();
        for i in 0..81 {
            parts.push(json!({
                "type": "tool-call",
                "toolCallId": format!("call-{i}"),
                "tool": if i % 3 == 0 { "read_file" } else { "bash" },
                "args": {"path": format!("crates/mod_{i}.rs")},
                "durationMs": 12 + (i % 17),
                "result": "ok"
            }));
        }
        let body = if awaiting {
            "本轮执行在收尾前失去回执确认，宿主已保留现场供核对。请先核对已有改动和记录，避免重复执行。"
        } else {
            "已完成职责核对：补丁中的 14 项定向测试均通过。由于隔离工作区内的 Git 暂存权限被拒绝，我保留了可审查补丁。本轮已按请求取消。"
        };
        parts.push(json!({"type": "text", "content": body}));
        let code = if awaiting {
            "execution_outcome_unknown"
        } else {
            "CANCELLED"
        };
        let window = json!([
            {"id":"brief-r41","role":"user","senderKind":"task_brief","content":"Delegated Task: 用执行预设和本轮职责替代界面上的「子 Agent」\nObjective:\n核对职责展示与收件人路径，并验证隔离工作区提交。"},
            {
                "id": "external-worker-a1",
                "role": "assistant",
                "turnId": "turn-69",
                "createdAt": "2026-12-23T10:46:00Z",
                "interrupted": true,
                "streamFailure": {"code": code, "causeCode": code},
                "content": body,
                "segments": parts,
            }
        ]);
        // Simulate the exact r40 terminal reattach duplicate tail (different stream ID, startedAt, 0 tool steps).
        let tail = json!({
            "streamId": "worker-u1",
            "assistantMessageId": "worker-u1",
            "isStreaming": false,
            "interrupted": true,
            "startedAt": 1798022765000_i64,
            "accumulatedText": body,
            "segments": [],
        });
        return (
            json!({"sessionId":"r28-run"}),
            json!({"window":window}),
            tail,
        );
    }
    let (s, p) = worker();
    (s, p, Value::Null)
}

pub(super) fn worker() -> (Value, Value) {
    if suite("r46-worker-claim-unconfirmed") {
        return (
            json!({"sessionId":"r28-run","followUpEpoch":0}),
            json!({"window":[
                {"id":"brief","role":"user","senderKind":"task_brief",
                 "content":"Delegated Task: 核对附件和报告\nObjective:\ndeliveryContract=\"code_patch\"\n核对附件和报告。"},
                {"id":"progress","role":"assistant","createdAt":"2026-12-25T12:20:00Z",
                 "content":"附件布局已调整。编译检查尚未结束，结果仍需核对。"}
            ]}),
        );
    }
    if suite("r45g-subworker-followup-and-queue") {
        let window = json!([
            {
                "id": "brief-r45g",
                "role": "user",
                "senderKind": "task_brief",
                "content": "Delegated Task: 子 Worker 原地续聊与四引擎排队平权核验\nObjective:\ndeliveryContract=\"code_patch\"\n在当前工作树核对 v11 递送队列与原地续聊状态机，输出验证结论。"
            },
            {
                "id": "r45g-t1",
                "role": "assistant",
                "createdAt": "2026-12-25T12:20:00Z",
                "segments": [
                    {"type": "tool-call", "tool": "read_file", "args": {"path": "crates/peer-store/src/matter/v11/delivery.rs"}, "result": "已读取", "durationMs": 22},
                    {"type": "text", "content": "第 1 轮核验已完成：`worker_delivery_heads` 与 `worker_deliveries` 的 `running <-> settled` 原子迁移全部通过，10,000-seed DST 零违例。"}
                ]
            },
            {
                "id": "r45g-user-followup",
                "role": "user",
                "senderRole": "user",
                "createdAt": "2026-12-25T12:22:00Z",
                "content": "接着在这个子线程里补充核验一下 Codex turn/steer 回合尾端竞态与 Claude/ACP 不静默杀工具的保护。"
            },
            {
                "id": "r45g-t2",
                "role": "assistant",
                "createdAt": "2026-12-25T12:22:18Z",
                "live": true,
                "segments": [
                    {"type": "tool-call", "tool": "bash", "args": {"command": "cargo test -p peer-project-agent --lib supervisor::delivery"}, "result": "20/20 cells PASS", "durationMs": 48},
                    {"type": "text", "content": "已按第 2 轮原地续聊核对完成：Codex `runtime_steer_turn_ended` 竞态无缝回退为原地续聊，Claude Code 与 ACP 处于审批/写工具期时仅置顶排队绝不静默中止。正在收口剩余检查项…"}
                ]
            }
        ]);
        return (
            json!({"sessionId": "r28-run", "followUpEpoch": 1}),
            json!({"window": window}),
        );
    }
    let completed =
        suite("task-workspace-completed-delivery") || suite("r36-subagent-done-orca-matter");
    if completed
        || suite("r36-subagent-running-trace-waterfall")
        || suite("r37-subagent-equal-height-three-cards")
        || suite("r38-subagent-model-effort-local-time")
        || suite("r36-subagent-drawer-closed")
        || suite("task-workspace-four-identities-live")
        || suite("task-workspace-with-matter-drawer")
    {
        let mut window = json!([
        {"id":"brief-1","role":"user","senderKind":"task_brief","content":"Delegated Task: 盘点本机开发缓存与临时目录\nObjective:\ndeliveryContract=\"research_report\"\n只读核对占用，排除运行中的构建。\nSuccess Criteria:\n- [manual] 标明核查时间和范围"},
        {"id":"t1","role":"assistant","createdAt":"2026-12-22T23:08:00","segments":[{"type":"thinking","durationMs":4200,"content":"先核对目录清单"},{"type":"tool-call","tool":"read_file","result":"已读取","args":{"path":"spec.md"}},{"type":"text","content":"发现三处旧构建目录。是否排除仍在使用的 r31，仅列出其余三处？"}]},
        {"id":"steer","role":"user","senderRole":"parent_bot","createdAt":"2026-12-22T23:09:00","content":"排除运行中的 r31，补齐以下两项后交报告。\n- 核对最后修改时间和占用情况\n- 附上可复核的只读命令"},
        {"id":"owner","role":"user","senderRole":"user","createdAt":"2026-12-22T23:09:00","content":"顺便列一下超过 1 GB 的开发缓存，先别删。"},
        {"id":"t2","role":"assistant","createdAt":"2026-12-22T23:09:00","live":!completed,"segments":[
        {"type":"thinking","durationMs":4200,"captureOpen":true,"content":"收到补充指引。先排除运行中的 r31，再核对三处旧构建目录的修改时间和空间占用。\n还要单独列出超过 1 GB 的开发缓存，避免把可重新生成的缓存和项目源文件混在一起。\n如果无法查询进程占用，我会把对应目录标为未知，不作安全清理承诺。"},
        {"type":"tool-call","tool":"read_file","args":{"path":"~/.peer-agent/project-runtime/matters/14b2/spec.md"},"result":"已读取","durationMs":18},
        {"type":"tool-call","tool":"bash","args":{"command":"lsof +D /private/tmp/build-archive"},"captureOpen":true,"readOnly":true,"result":{"status":"denied","code":"read_only_shell_denied","dispatched":false,"reason":"process_visibility_denied"}}]}
        ]);
        if suite("r38-subagent-model-effort-local-time") {
            window[1]["createdAt"] = json!("2026-12-23T03:52:00Z");
            window[2]["createdAt"] = json!("2026-12-23T03:53:00Z");
            window[3]["createdAt"] = json!("2026-12-23T03:54:00Z");
            window[4]["createdAt"] = json!("2026-12-23T03:55:00Z");
        }
        window[4]["modelSpans"] =
            json!([{"offsetMs":0,"durationMs":4200},{"offsetMs":4218,"durationMs":780}]);
        window[4]["durationMs"] = json!(4998);
        window[4]["segments"][1]["offsetMs"] = json!(4200);
        window[4]["segments"][2]["offsetMs"] = json!(4998);
        if completed {
            window[4]["segments"].as_array_mut().unwrap().push(json!({"type":"text","content":"**盘点报告已整理**\n\n已排除运行中的 r31。三处旧构建目录共 3.8 GB，占用情况尚未核实，未删除任何文件。"}))
        }
        return (json!({"sessionId":"r28-run"}), json!({"window":window}));
    }
    (
        json!({"workingPlan":{"epoch":0,"total":3,"completed":1,"summary":"检查导出结果","steps":[{"title":"读取项目文档"},{"title":"核对导出文件"},{"title":"整理报告"}]}}),
        json!({"window":[
        {"id":"a","role":"user","senderKind":"task_brief","content":"检查发布说明\n核对中英文版本与操作步骤，列出需要补充的内容。"},
        {"id":"b","role":"user","senderRole":"parent_bot","content":"先检查文档中的安装说明，再核对归档。"},
        {"id":"c","role":"user","senderRole":"user","content":"请把检查结果放在同一份报告里。"},
        {"id":"d","role":"assistant","live":true,"segments":[{"type":"text","content":"我会先核对 **安装说明**，再检查打包目录。"},{"type":"thinking","content":"比对版本号与归档清单"},{"type":"tool-call","toolCallId":"1","tool":"read_file","args":{"path":"README.md"},"durationMs":18,"result":"# Peer Agent"},{"type":"tool-call","toolCallId":"2","tool":"bash","args":{"command":"cat VERSION"},"durationMs":41,"result":"0.2.0-rc.1","captureOpen":true},{"type":"text","content":"版本号一致，正在核对归档文件。"}]}
        ]}),
    )
}
