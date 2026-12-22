//! Isolated offscreen scenes. Only the Prohibited capture host calls this module.
use super::*;
pub(super) fn shots(suite: &str) -> Option<Vec<ShotSpec>> {
    let (paper, dark) = match suite {
        "tahoe-fast-mode-picker" => (
            "tahoe-fast-mode-picker-paper-2x.png",
            "tahoe-fast-mode-picker-obsidian-2x.png",
        ),
        "tahoe-fast-mode-routing" => (
            "tahoe-fast-mode-routing-paper-2x.png",
            "tahoe-fast-mode-routing-obsidian-2x.png",
        ),
        "tahoe-motion-surfaces" => (
            "tahoe-motion-surfaces-paper-2x.png",
            "tahoe-motion-surfaces-obsidian-2x.png",
        ),
        "tahoe-runtime-unready-guide" => (
            "tahoe-runtime-unready-guide-paper-2x.png",
            "tahoe-runtime-unready-guide-obsidian-2x.png",
        ),
        "tahoe-usage-antigravity-stats" => (
            "tahoe-usage-antigravity-stats-paper-2x.png",
            "tahoe-usage-antigravity-stats-obsidian-2x.png",
        ),
        "tahoe-workpanel-expanded" => (
            "tahoe-workpanel-expanded-paper-2x.png",
            "tahoe-workpanel-expanded-obsidian-2x.png",
        ),
        "tahoe-processing-gap" => (
            "tahoe-processing-gap-paper-2x.png",
            "tahoe-processing-gap-obsidian-2x.png",
        ),
        "tahoe-processing-multiline" => (
            "tahoe-processing-multiline-paper-2x.png",
            "tahoe-processing-multiline-obsidian-2x.png",
        ),
        "tahoe-reply-gap" => (
            "tahoe-reply-gap-paper-2x.png",
            "tahoe-reply-gap-obsidian-2x.png",
        ),
        "tahoe-chat" => ("tahoe-chat-paper-2x.png", "tahoe-chat-obsidian-2x.png"),
        "tahoe-settings" => (
            "tahoe-settings-paper-2x.png",
            "tahoe-settings-obsidian-2x.png",
        ),
        "tahoe-empty" => ("tahoe-empty-paper-2x.png", "tahoe-empty-obsidian-2x.png"),
        "tahoe-model-mismatch" => (
            "tahoe-model-mismatch-paper-2x.png",
            "tahoe-model-mismatch-obsidian-2x.png",
        ),

        "running-attempt-reattach" => (
            "running-attempt-reattach-paper-2x.png",
            "running-attempt-reattach-obsidian-2x.png",
        ),
        "pinned-single-selected" => (
            "pinned-single-selected-paper-2x.png",
            "pinned-single-selected-obsidian-2x.png",
        ),

        "effect-unknown-banner" => (
            "effect-unknown-banner-paper-2x.png",
            "effect-unknown-banner-obsidian-2x.png",
        ),
        "composer-busy-queue" => (
            "composer-busy-queue-paper-2x.png",
            "composer-busy-queue-obsidian-2x.png",
        ),
        "send-and-images" => (
            "send-and-images-paper-2x.png",
            "send-and-images-obsidian-2x.png",
        ),
        "engines-add" => ("engines-add-paper-2x.png", "engines-add-obsidian-2x.png"),
        "engines-detail" => (
            "engines-detail-paper-2x.png",
            "engines-detail-obsidian-2x.png",
        ),
        "pinned-multi" => ("pinned-multi-paper-2x.png", "pinned-multi-obsidian-2x.png"),
        "pinned-two" => ("pinned-two-paper-2x.png", "pinned-two-obsidian-2x.png"),
        "pinned-probe" => ("pinned-probe-paper-2x.png", "pinned-probe-obsidian-2x.png"),
        "work-panel-fenced-worktree" => (
            "work-panel-fenced-worktree-paper-2x.png",
            "work-panel-fenced-worktree-obsidian-2x.png",
        ),
        "matter-detail-fenced-worktree" => (
            "matter-detail-fenced-worktree-paper-2x.png",
            "matter-detail-fenced-worktree-obsidian-2x.png",
        ),
        "fenced-worktree-confirm-modal" => (
            "fenced-worktree-confirm-modal-paper-2x.png",
            "fenced-worktree-confirm-modal-obsidian-2x.png",
        ),
        "working-matter" => (
            "working-matter-paper-2x.png",
            "working-matter-obsidian-2x.png",
        ),
        "process-waterfall" => (
            "v010-process-waterfall-paper-2x.png",
            "v010-process-waterfall-obsidian-2x.png",
        ),
        "process-wide-canvas" => (
            "v010-process-wide-canvas-paper-2x.png",
            "v010-process-wide-canvas-obsidian-2x.png",
        ),
        "process-panel" => (
            "process-panel-paper-2x.png",
            "process-panel-obsidian-2x.png",
        ),
        "quoted-reply" => ("quoted-reply-paper-2x.png", "quoted-reply-obsidian-2x.png"),
        "composer-live-telemetry" => (
            "composer-live-telemetry-paper-2x.png",
            "composer-live-telemetry-obsidian-2x.png",
        ),
        "status-dots" => ("status-dots-paper-2x.png", "status-dots-obsidian-2x.png"),
        "tahoe-usage-loading" => (
            "tahoe-usage-loading-paper-2x.png",
            "tahoe-usage-loading-obsidian-2x.png",
        ),
        "quota-masonry" => (
            "quota-masonry-paper-2x.png",
            "quota-masonry-obsidian-2x.png",
        ),
        "composer-telemetry" => (
            "composer-telemetry-paper-2x.png",
            "composer-telemetry-obsidian-2x.png",
        ),
        _ => return None,
    };
    let settings = suite == "tahoe-fast-mode-routing"
        || suite.starts_with("engines-")
        || matches!(suite, "tahoe-settings" | "tahoe-runtime-unready-guide");
    Some(
        [
            ("paper", paper, FrostTheme::Paper),
            ("obsidian", dark, FrostTheme::Obsidian),
        ]
        .into_iter()
        .map(|(key, file, theme)| ShotSpec {
            key,
            file,
            theme,
            mode: if settings {
                ShellViewMode::SettingsCenter
            } else {
                ShellViewMode::Main
            },
            select_group: None,
            select_bot_idx: Some(if suite == "pinned-single-selected" {
                0
            } else {
                1
            }),
            popover: if suite == "tahoe-fast-mode-picker" {
                CapturePopoverMode::RuntimeCapsule
            } else {
                CapturePopoverMode::None
            },
            right_route: (suite == "matter-detail-fenced-worktree")
                .then(|| RightPanelRoute::MatterDetail("old-61".into())),
            settings_section: settings.then_some(if suite == "tahoe-fast-mode-routing" {
                SettingsSection::Routing
            } else {
                SettingsSection::Runtimes
            }),
            bot_drawer_open: suite == "tahoe-motion-surfaces",
        })
        .collect(),
    )
}
pub(super) fn prepare(s: &mut crate::state::RuntimeSnapshot, dir: &Path, suite: &str) {
    if (suite.starts_with("engines-")
        || matches!(suite, "tahoe-settings" | "tahoe-runtime-unready-guide"))
        || matches!(
            suite,
            "quota-masonry" | "tahoe-usage-loading" | "tahoe-usage-antigravity-stats"
        )
    {
        apply_wave4_verification_fixture(s);
        crate::state_wave4::catalog_fixture(&mut s.runtime_directory);
        if suite == "tahoe-runtime-unready-guide" {
            crate::state_wave4::unready_fixture(&mut s.runtime_directory);
        }
        if matches!(
            suite,
            "quota-masonry" | "tahoe-usage-loading" | "tahoe-usage-antigravity-stats"
        ) {
            let channels = &mut s.usage_state.channels;
            let base = channels[0].clone();
            *channels = [
                ("antigravity", "Antigravity", 4),
                ("cursor", "Cursor", 3),
                ("claude_code", "Claude Code", 0),
                ("peer", "GLM Coding Plan", 2),
                ("codex", "Codex CLI", 2),
                ("gemini", "Gemini CLI", 1),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (kind, label, count))| {
                let mut card = base.clone();
                card.id = kind.into();
                card.name = label.into();
                card.channel_id = if kind == "peer" { "glm" } else { kind }.into();
                card.runtime_kind = kind.into();
                let pct = 18 + i as u8 * 9;
                card.effective_availability_pct = Some(pct);
                card.summary_line = if count == 0 {
                    "等待下一次更新".into()
                } else {
                    format!("剩余 {pct}%")
                };
                card.plan_tier = None;
                card.health = if i == 0 {
                    crate::rpc::QuotaHealth::Warn
                } else {
                    crate::rpc::QuotaHealth::Ok
                };
                card.windows = (0..count)
                    .map(|j| {
                        let mut w = base.windows[j % 2].clone();
                        w.id = format!("{kind}-{j}");
                        w.label = ["5 小时", "每周", "每月", "快速模型"][j].into();
                        w.is_bottleneck = false;
                        w.health = card.health;
                        w.remaining_pct = Some(pct + 7 * j as u8);
                        w
                    })
                    .collect();
                card
            })
            .collect();
            if suite == "tahoe-usage-antigravity-stats" {
                let ch = &mut channels[0];
                ch.effective_availability_pct = Some(61);
                ch.health = crate::rpc::QuotaHealth::Ok;
                ch.windows.truncate(2);
                for (w, (name, n)) in ch
                    .windows
                    .iter_mut()
                    .zip([("Gemini 每周", 61), ("Gemini 5 小时", 98)])
                {
                    w.label = name.into();
                    w.remaining_pct = Some(n);
                    w.health = crate::rpc::QuotaHealth::Ok;
                }
                ch.summary_line = "剩余额度".into();
                // Read the isolated ledger through the production usage.snapshot RPC.
                s.usage_state.daily_points.clear();
            }
            if suite == "tahoe-usage-loading" {
                let mut extra = base;
                extra.id = "deepseek".into();
                extra.name = "DeepSeek".into();
                extra.channel_id = "deepseek".into();
                extra.runtime_kind = "peer".into();
                channels.push(extra);
                for ch in channels {
                    ch.windows.clear();
                    ch.balance_display = None;
                    ch.effective_availability_pct = None;
                    ch.plan_tier = None;
                    ch.summary_line = "暂无官方额度或月度预算".into();
                }
                s.usage_state.daily_points.clear();
                s.usage_state.quota_loading = true;
            }
        }
        return;
    }
    if suite == "tahoe-fast-mode-routing" {
        apply_wave4_verification_fixture(s);
        let engine = &mut s.runtime_catalog.engines[1];
        engine.models[0].supports_fast_mode = true;
        s.model_routing.primary = crate::rpc::RuntimeBinding {
            kind: engine.kind.clone(),
            instance_id: engine.instance_id.clone(),
            model: Some(engine.models[0].id.clone()),
            effort: Some("high".into()),
            fast_mode: Some(true),
            ..Default::default()
        };
        return;
    }
    composer_capture::prepare_actions(s, dir);
    if suite == "tahoe-fast-mode-picker" {
        let engine = &mut s.runtime_catalog.engines[1];
        for m in &mut engine.models {
            m.supported_efforts.truncate(4);
            m.supports_fast_mode = m.is_default;
        }
        s.conversations
            .get_mut(&s.bots[1].workspace_id)
            .unwrap()
            .active_runtime
            .as_mut()
            .unwrap()
            .fast_mode = Some(true);
    }
    if suite == "pinned-single-selected" {
        s.global_pinned = true;
        s.pin_order = vec![s.bots[0].roster_key()];
        return;
    }
    let bot = &s.bots[1];
    let ws = bot.workspace_id.clone();
    let logical = bot.effective_conversation_id();
    let c = s.conversations.get_mut(&ws).unwrap();
    c.logical_conversation_id = logical.clone();
    if suite.starts_with("pinned-") {
        s.global_pinned = true;
        s.pin_order = s
            .bots
            .iter()
            .take(if suite == "pinned-two" { 2 } else { 3 })
            .map(|b| b.roster_key())
            .collect();
    }
    let mut rows = vec![
        json!({"id":"u","role":"user","content":"整理一下本次更新，列出核对结果。","createdAt":"2026-12-21T07:35:30Z"}),
    ];
    if suite.starts_with("tahoe-") {
        s.global_pinned = true;
        s.pin_order = s.bots.iter().take(3).map(|b| b.roster_key()).collect();
        c.loaded = true;
        c.live_turn = None;
        c.has_older = false;
        let projection = s.projections.entry(ws.clone()).or_default();
        projection.archived_total = 65;
        projection.logical_conversation_id = logical.clone();
        projection.items=vec![serde_json::from_value(json!({"matterId":"review","title":"核对更新说明与安装包","presentation":{"phase":"running","tone":"active","badgeLabel":{"zh":"执行中","en":"Running"}}})).unwrap()];
    }
    match suite{
        "tahoe-empty"=>rows.clear(),
        "tahoe-model-mismatch"=>{
            rows=vec![json!({"id":"original","role":"user","inputId":"image","content":"请帮我核对这张图里的界面细节。"}),
            json!({"kind":"system_card","id":"card","role":"assistant","card":"agent_unavailable","replyTo":["original"],"meta":{"diagnostic":{"failureStage":"frozen","causeCode":"MODEL_MISMATCH","diagnosticId":"sample","retryable":false}}})];
            s.projections.get_mut(&ws).unwrap().attempts=vec![json!({"attemptId":"sample","inputId":"image","state":"failed","failure":{"failureStage":"frozen","causeCode":"MODEL_MISMATCH"}})];
        }
        "tahoe-motion-surfaces"|"tahoe-fast-mode-picker"|"tahoe-chat"|"tahoe-reply-gap"|"tahoe-workpanel-expanded"=>{
            rows.clear();
            for (i,(ask,reply)) in [
                ("先看看这次更新的范围。","这次主要调整了会话、工作现场和引擎设置。历史消息和草稿都保留在原处。"),
                ("上一轮测试还有哪些问题？","有两处需要复核。切换引擎后，排队中的消息要沿用发送时的绑定。另一处是失败提示，需要给出能直接使用的恢复入口。"),
                ("这两处现在进展如何？","**会话恢复**\n\n已核对排队、停止和重新发送。失败消息可以填回输入框，确认后再发送。\n\n**引擎设置**\n\n切换页面后，正在编辑的内容会保留。"),
                ("帮我把检查结果整理成一份简短的清单。","已整理好，按验收顺序列在下面。\n\n| 检查项 | 结果 |\n| --- | --- |\n| 历史消息与附件 | 已核对 |\n| 深浅主题切换 | 已核对 |\n| 安装包签名 | 核对中 |"),
                ("保留原来的猫头，启动页只调整玻璃材质。","好的，保留居中的猫头和启动提示。等安装包核对完成，我会把两种主题的截图一起整理好。")
            ].into_iter().enumerate(){
                rows.push(json!({"id":format!("u{i}"),"role":"user","content":ask}));
                rows.push(json!({"id":format!("a{i}"),"kind":"agent_reply","replyTo":[format!("u{i}")],"content":reply,"directSteps":[{"toolCallId":format!("step{i}"),"action":"read_file","status":"succeeded","durationMs":1240}],"meta":{"runtimeKind":"codex","durationMs":3450,"runtimeContextUsage":{"used":18100,"size":98000}}}));
            }
        }

        "running-attempt-reattach"|"tahoe-processing-gap"|"tahoe-processing-multiline"=>{
            s.global_pinned=false;s.pin_order=vec![bot.roster_key()];
            s.bots[1].active_sessions.clear();s.bots[1].state=Default::default();
            rows=vec![json!({"id":"u","inputId":"input","role":"user","content":"好","createdAt":"2026-12-21T10:40:00Z"})];
            let p=s.projections.entry(ws.clone()).or_default();p.logical_conversation_id=logical;
            p.attempts=vec![json!({"inputId":"input","attemptId":"turn","state":"running","version":3})];c.live_turn=None;
        }
        "effect-unknown-banner"=>{
            rows.push(json!({"id":"u2","inputId":"input","role":"user","content":"核对打包记录，完成后再更新说明。","createdAt":"2026-12-21T07:36:00Z"}));
            let p=s.projections.entry(ws.clone()).or_default();
            p.logical_conversation_id=logical;
            p.attempts=vec![json!({"inputId":"input","state":"effect_unknown","attemptId":"turn","createdAtMs":1797838560000u64,"version":4,"actionIds":["reconcile","confirm_skip_unknown"],"failure":{"subject":{"attemptId":"turn"},"failureStage":"codex_turn","causeCode":"STREAM_DISCONNECTED","durationMs":98311,"retryable":false}})];
            p.actions=["reconcile","confirm_skip_unknown"].map(|kind|json!({"actionId":kind,"kind":kind,"subject":{"attemptId":"turn"},"enabled":true,"version":4})).to_vec();
            s.bots[1].state.running=0;s.bots[1].state.needs_you=1;
        }
        "send-and-images"|"composer-busy-queue"=>{
            for (i,label) in ["先看第一版配色。","这是调整后的第二版。","请对照这两版检查新图。"].into_iter().enumerate(){
                let pixels:Vec<_>=(0..320*240).flat_map(|n|{
                    let (x,y)=((n%320)as f32,(n/320)as f32);
                    let colors=[[33,112,105],[174,95,42],[66,78,142]];
                    let base=colors[i];
                    let light=((x-210.).hypot(y-74.)<30.) as u8;
                    let t=if light!=0{0.88}else if y>165.+(x/46.+i as f32).sin()*32.{0.05}else if y>114.+(x/60.).cos()*28.{0.28}else{0.48+y/500.};
                    let mix=|c:u8|(c as f32*(1.-t)+244.*t)as u8;
                    [mix(base[0]),mix(base[1]),mix(base[2]),255]
                }).collect();
                use base64::Engine;
                let data=base64::engine::general_purpose::STANDARD.encode(nsh_core::image::rgba_png(320,240,&pixels));
                rows.push(json!({"id":format!("msg-{i}"),"role":"user","inputId":format!("input-{i}"),"content":label,"attachments":[{"id":format!("img-{i}"),"kind":"image","mimeType":"image/png","name":"配色.png","dataUrl":format!("data:image/png;base64,{data}")}]}));
            }
        }
        "work-panel-fenced-worktree"|"matter-detail-fenced-worktree"|"fenced-worktree-confirm-modal"=>{
            s.pin_order=vec![bot.roster_key()];
            s.bots[1].active_sessions=["paused","stopped","abandoned","cancelled","idle"].into_iter().map(|status|crate::rpc::BotListSession{title:format!("历史任务 {status}"),status:status.into(),..Default::default()}).collect();
            s.bots[1].active_session_total=5;
            let p=s.projections.entry(ws.clone()).or_default();p.archived_total=65;p.items.clear();
            s.fenced_checkouts.insert(ws.clone(),vec![json!({"worktreeId":"b45a0395","clearMode":"remove_directory","shortId":"b45a0395","branch":"PeerAgent/task/RC55-3c066846da11e47d","worktreePath":"goal-plans/worktrees/plan-matter-b45a0395","matterNumber":61,"matterId":"old-61","matterTitle":"核对交付目录","fenceCount":1,"legacyMissingProof":true,"directoryExists":true,"dirty":false,"aheadCount":0,"uncommittedCount":0,"canOwnerManualClear":true})]);
            if suite!="matter-detail-fenced-worktree" {
                let extra=json!({"worktreeId":"ba648a86","shortId":"ba648a86","clearMode":"clear_record_only","directoryBlockedReason":"WORKTREE_IDENTITY_CHANGED","branch":"PeerAgent/task/task-0c05a0372cc54fda9652eaa40cbbd4f8","worktreePath":"goal-plans/worktrees/plan-matter-ba648a86","matterNumber":11,"matterId":"old-11","matterTitle":"回复详情：无子筛选分类时隐藏筛选栏","fenceCount":1,"legacyMissingProof":true,"directoryExists":true,"gitStateUnknown":true,"portScanUnavailable":false,"canOwnerManualClear":true});
                let items=s.fenced_checkouts.get_mut(&ws).unwrap();
                if suite=="fenced-worktree-confirm-modal" {items.clear();}
                items.push(extra);
            }
            s.matter_details.insert("old-61".into(),crate::rpc::MatterDetailSnapshot{workspace_id:ws.clone(),matter_id:"old-61".into(),number:61,revision:15,title:"核对交付目录".into(),goal:"检查交付目录及变更记录。".into(),status:"cancelled".into(),lifecycle_state:"cancelled".into(),..Default::default()});
            rows.push(json!({"id":"r","kind":"agent_reply","content":"第 61 项任务已取消。工作目录仍受保护，可在工作现场复核。"}));
        }
        "working-matter"=>{
            s.pin_order=vec![bot.roster_key()];
            s.bots[1].active_sessions.clear();
            s.bots[1].state=Default::default();
            let p=s.projections.entry(ws.clone()).or_default();
            p.archived_total=65;
            p.items=vec![serde_json::from_value(json!({"matterId":"fresh","title":"核对交付目录和变更记录","presentation":{"phase":"running","tone":"active","badgeLabel":{"zh":"执行中","en":"Running"}}})).unwrap()];
            rows.push(json!({"id":"r","kind":"agent_reply","content":"已派发任务，正在核对交付目录和变更记录。"}));
        }
        "process-waterfall"|"process-wide-canvas"=>{
            let base=1797838530000_u64;
            let samples=[
                ("File ../../../.gemini/antigravity-cli/mcp/matter_spec.json",2400,27),
                ("MCP Tool worker_start",8200,198),
                (r#"rg -n "spec_ref|specRef""#,14500,156),
                ("ls -la /Users/fixture/work/Peer-Agent",20600,148),
                ("MCP Tool matter_read",26700,277),
                ("File ../../../.gemini/antigravity-cli/mcp/matter_create.json",33500,26),
                (r#"grep -n "worker_start" /Users/fixture/src"#,39100,70),
                ("ls /Users/fixture/work/Peer-Agent/src",45300,31),
                ("View ../../../.gemini/antigravity-cli/mcp/matter_handoff.json",50100,25),
            ];
            let steps:Vec<_>=(0..29).map(|i|{
                let (name,start,ms)=if i<9{samples[i]}else{
                    let actions=["MCP Tool matter_list","File ../../../.gemini/antigravity-cli/mcp/worker_start.json","rg -n deliveryContract","ls /Users/fixture/work/Peer-Agent/src","MCP Tool worker_show"];
                    let n=(i-9) as u64;
                    (actions[i%5],55000+n/4*28500+[0,1900,4800,10600][(i-9)%4], [1270,1120,1790,1588][(i-9)%4])
                };
                json!({"toolCallId":format!("t{i}"),"action":name,"status":if i==1||i==20{"failed"}else{"succeeded"},
                    "startedAtMs":base+start,"endedAtMs":base+start+ms,"durationMs":ms,
                    "target":match i{0=>r#"{"path":"../../../.gemini/antigravity-cli/mcp/matter_spec.json"}"#,1|4=>r##"{"matterId":"#65"}"##,_=>"{}"},
                    "resultSummary":if i==0{"已读取任务书定义。"}else{""}})
            }).collect();
            rows[0]["content"]=json!("检查任务书和工作目录，确认任务 #65 的启动情况。");
            rows.push(json!({"id":"r","kind":"agent_reply","content":"已核对任务书和工作目录。任务 #65 启动失败，尚未修改文件。","directSteps":steps,
                "startedAtMs":base,"finishedAtMs":base+196400,"meta":{"durationMs":196400,"runtimeKind":"acp","runtimeContextUsage":{"used":3000,"size":100000}}}));
        }
        "process-panel"=>{
            let steps:Vec<_>=(0..12).map(|i|{
                let (action,target,status)=match i {
                    0=>("run_command",r#"{"command":"cd apps/desktop-nsh && cargo test --locked --lib"}"#,"succeeded"),
                    1=>("read_file",r#"{"path":"/workspace/src/ui/conversation/quiet_rail.rs"}"#,"succeeded"),
                    2=>("search_files",r#"{"query":"未归档的检查结果"}"#,"failed"),
                    3=>("edit_file","release-notes/zh-CN.md","waiting_approval"),
                    4=>("peer_control/matter_list","{}","running"),
                    5=>("read_file","release-notes/en.md","skipped"),
                    _=>("read_file","检查发布说明与版本记录","succeeded")
                };
                json!({"toolCallId":format!("t{i}"),"action":action,"target":target,"status":status,"durationMs":if i<5{Some(34+i*5)}else{None},"resultSummary":if i==0{"所选测试全部通过。"}else{""}})
            }).collect();
            rows.push(json!({"id":"r","kind":"agent_reply","content":"正在核对本次更新。测试已通过，另有两项需要确认。","directSteps":steps,"meta":{"durationMs":3482}}));
        }
        "quoted-reply"=>{
            rows.push(json!({"id":"source","kind":"agent_reply","content":"已找到问题。旧账本中有一部分记录没有关联会话。"}));
            rows.push(json!({"id":"quote","role":"user","content":"请保留原始记录，先核对归属。","quoteRefs":[{"messageId":"source","senderName":"大皮","excerpt":"### 根因链路\n1. **旧账本里混有 80 条无会话的 `执行` 记录**，需要按执行时间和来源逐一核对。"}]}));
        }
        "status-dots"=>{
            rows.clear();
            for (i,(status,content)) in [("succeeded","已完成文件核对。"),("failed","一项检查失败。"),("waiting_approval","有一项操作等待确认。"),("skipped","后续任务尚未开始。"),("running","正在整理检查结果。")].into_iter().enumerate(){
                let steps:Vec<_>=(0..3).map(|n|json!({"toolCallId":format!("t{n}"),"action":"read_file","status":status})).collect();
                rows.push(json!({"id":format!("step-{i}"),"kind":"agent_reply","content":content,"directSteps":steps}));
            }
        }
        _=>rows.push(json!({"id":"r","kind":"agent_reply","content":"已整理更新说明，三项检查均已完成。","directSteps":[{"toolCallId":"a","action":"read_file","status":"succeeded"},{"toolCallId":"b","action":"query_git","status":"succeeded"},{"toolCallId":"c","action":"write_file","status":"succeeded"}],"meta":{"runtimeKind":"codex","durationMs":10000,"runtimeContextUsage":{"used":95780,"size":258400},"usage":{"inputTokens":32000,"outputTokens":482,"cacheReadTokens":68000,"estimatedCost":"0.082","currency":"USD"}}})),
    }
    c.messages = crate::rpc::decode_read_conversation(&json!({"messages":rows})).messages;
    if suite == "composer-busy-queue" {
        s.column_widths = Some([260, 440]);
        c.active_runtime = Some(crate::rpc::RuntimeBinding {
            kind: "peer".into(),
            instance_id: Some("local:peer".into()),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("high".into()),
            ..Default::default()
        });
        let draft = c.messages.pop().unwrap();
        c.draft_attachments = draft.attachments;
        c.messages.remove(0);
        crate::state::merge_bot_activity(s, crate::rpc::BotActivityNotification::from_params(
            &json!({"workspaceId":ws,"turnId":"active","phase":"responding","revision":1,"replyTo":["input-1"],"runtimeContextUsage":{"used":18000,"size":258400}})
        ).unwrap());
    } else if suite == "composer-live-telemetry" {
        crate::state::merge_bot_activity(s,crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"turnId":"fresh","phase":"responding","revision":3,"elapsedMs":10000,"replyText":"正在核对下一组更新。","runtimeContextUsage":{"used":97580,"size":1048576},"usage":{"inputTokens":32000,"cacheReadTokens":68000,"outputTokens":482}})).unwrap());
    }
}
