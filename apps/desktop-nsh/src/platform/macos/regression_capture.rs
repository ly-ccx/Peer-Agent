//! Isolated offscreen scenes. Only the Prohibited capture host calls this module.
use super::*;
pub(super) fn shots(suite: &str) -> Option<Vec<ShotSpec>> {
    let (paper, dark) = match suite {
        "r29-processing-runtime" => (
            "r29-processing-runtime-paper-2x.png",
            "r29-processing-runtime-obsidian-2x.png",
        ),
        "r29-matter-narrow-running" => (
            "r29-matter-narrow-running-paper-2x.png",
            "r29-matter-narrow-running-obsidian-2x.png",
        ),
        "r29-matter-narrow-spec-expanded" => (
            "r29-matter-narrow-spec-expanded-paper-2x.png",
            "r29-matter-narrow-spec-expanded-obsidian-2x.png",
        ),
        "r29-matter-narrow-needsyou" => (
            "r29-matter-narrow-needsyou-paper-2x.png",
            "r29-matter-narrow-needsyou-obsidian-2x.png",
        ),
        "r29-matter-wide-dual" => (
            "r29-matter-wide-dual-paper-2x.png",
            "r29-matter-wide-dual-obsidian-2x.png",
        ),
        "r29-matter-gate-and-polish" => (
            "r29-matter-gate-and-polish-paper-2x.png",
            "r29-matter-gate-and-polish-obsidian-2x.png",
        ),

        "r26-approval-and-gate" => (
            "r26-approval-and-gate-paper-2x.png",
            "r26-approval-and-gate-obsidian-2x.png",
        ),
        "r26-group-followup-stop" => (
            "r26-group-followup-stop-paper-2x.png",
            "r26-group-followup-stop-obsidian-2x.png",
        ),
        "r26-engine-install-live" => (
            "r26-engine-install-live-paper-2x.png",
            "r26-engine-install-live-obsidian-2x.png",
        ),
        "r28-link-notice" => (
            "r28-link-notice-paper-2x.png",
            "r28-link-notice-obsidian-2x.png",
        ),
        "r28-task-workspace-main-stage" => (
            "r28-task-workspace-main-stage-paper-2x.png",
            "r28-task-workspace-main-stage-obsidian-2x.png",
        ),
        "r28-matter-detail-collab-wide" => (
            "r28-matter-detail-collab-wide-paper-2x.png",
            "r28-matter-detail-collab-wide-obsidian-2x.png",
        ),
        "r28-engines-acp-connected-and-ready" => (
            "r28-engines-acp-connected-and-ready-paper-2x.png",
            "r28-engines-acp-connected-and-ready-obsidian-2x.png",
        ),
        "r28-composer-auto-model-acp" => (
            "r28-composer-auto-model-acp-paper-2x.png",
            "r28-composer-auto-model-acp-obsidian-2x.png",
        ),
        "r28-narrow-task-workspace" => (
            "r28-narrow-task-workspace-paper-2x.png",
            "r28-narrow-task-workspace-obsidian-2x.png",
        ),
        "r27-engine-delete" => (
            "r27-engine-delete-paper-2x.png",
            "r27-engine-delete-obsidian-2x.png",
        ),
        "r26-engine-auth-login-guide" => (
            "r26-engine-auth-login-guide-paper-2x.png",
            "r26-engine-auth-login-guide-obsidian-2x.png",
        ),
        "r26-remote-pairing-confirm" => (
            "r26-remote-pairing-confirm-paper-2x.png",
            "r26-remote-pairing-confirm-obsidian-2x.png",
        ),
        "r26-security-and-main-regression" => (
            "r26-security-and-main-regression-paper-2x.png",
            "r26-security-and-main-regression-obsidian-2x.png",
        ),
        "r26-main-align" => (
            "r26-main-align-paper-2x.png",
            "r26-main-align-obsidian-2x.png",
        ),
        "r25-timeline" => (
            "r25-timeline-order-and-process-paper-2x.png",
            "r25-timeline-order-and-process-obsidian-2x.png",
        ),
        "r25-work" => ("r25-work-paper-2x.png", "r25-work-obsidian-2x.png"),
        "r25-font" => (
            "r25-font-size-and-workbench-paper-2x.png",
            "r25-font-size-and-workbench-obsidian-2x.png",
        ),
        "r25-providers" => (
            "r25-settings-providers-clean-paper-2x.png",
            "r25-settings-providers-clean-obsidian-2x.png",
        ),
        "r25-usage" => (
            "r25-settings-usage-clean-paper-2x.png",
            "r25-settings-usage-clean-obsidian-2x.png",
        ),
        "r25-security" => (
            "r25-tray-and-security-paper-2x.png",
            "r25-tray-and-security-obsidian-2x.png",
        ),
        "r25-tray" => (
            "r25-tray-clean-paper-2x.png",
            "r25-tray-clean-obsidian-2x.png",
        ),
        "r25-quota" => (
            "r25-usage-overview-paper-2x.png",
            "r25-usage-overview-obsidian-2x.png",
        ),
        "r25-omp" => (
            "r25-omp-add-runtime-paper-2x.png",
            "r25-omp-add-runtime-obsidian-2x.png",
        ),
        "r24-scroll" => (
            "r24-liquid-glass-scroll-paper-2x.png",
            "r24-liquid-glass-scroll-obsidian-2x.png",
        ),
        "r24-quote" => (
            "r24-quote-reply-v010-paper-2x.png",
            "r24-quote-reply-v010-obsidian-2x.png",
        ),
        "r24-empty" => (
            "r24-liquid-glass-empty-paper-2x.png",
            "r24-liquid-glass-empty-obsidian-2x.png",
        ),
        "r23-recovery" => ("r23-recovery-paper-2x.png", "r23-recovery-obsidian-2x.png"),
        "r23-chat" => (
            "r23-ink-dapi-chat-paper-2x.png",
            "r23-ink-dapi-chat-obsidian-2x.png",
        ),
        "r23-process" => ("r23-process-paper-2x.png", "r23-process-obsidian-2x.png"),
        "r23-peer" => (
            "r23-ink-peer-empty-paper-2x.png",
            "r23-ink-peer-empty-obsidian-2x.png",
        ),
        "r23-research" => (
            "r23-ink-research-empty-paper-2x.png",
            "r23-ink-research-empty-obsidian-2x.png",
        ),
        "r23-appearance" => (
            "r23-settings-appearance-paper-2x.png",
            "r23-settings-appearance-obsidian-2x.png",
        ),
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
        "r23-quota-refresh" => (
            "r23-quota-refresh-paper-2x.png",
            "r23-quota-refresh-obsidian-2x.png",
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
    let settings = suite.starts_with("r26-engine")
        || suite == "r27-engine-delete"
        || suite == "r28-engines-acp-connected-and-ready"
        || suite.starts_with("r26-remote")
        || suite.starts_with("r26-security")
        || suite == "tahoe-fast-mode-routing"
        || suite.starts_with("engines-")
        || matches!(
            suite,
            "r25-providers"
                | "r25-security"
                | "r25-usage"
                | "r25-omp"
                | "r23-appearance"
                | "tahoe-settings"
                | "tahoe-runtime-unready-guide"
        );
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
            select_group: (suite == "r26-group-followup-stop").then_some("grp-v020-train"),
            select_bot_idx: Some(
                if matches!(
                    suite,
                    "pinned-single-selected" | "r26-approval-and-gate" | "r26-main-align"
                ) {
                    0
                } else {
                    1
                },
            ),
            popover: if suite == "r25-tray" {
                CapturePopoverMode::TrayPopover
            } else if suite == "tahoe-fast-mode-picker" || suite == "r28-composer-auto-model-acp" {
                CapturePopoverMode::RuntimeCapsule
            } else {
                CapturePopoverMode::None
            },
            right_route: if suite.starts_with("r29-matter-")
                || suite == "r28-matter-detail-collab-wide"
            {
                Some(RightPanelRoute::MatterDetail("r28".into()))
            } else if matches!(
                suite,
                "r28-task-workspace-main-stage" | "r28-narrow-task-workspace"
            ) {
                Some(RightPanelRoute::TaskWorkspace {
                    matter_id: "r28".into(),
                    run_id: "capture-run".into(),
                })
            } else if suite == "r25-font" {
                Some(RightPanelRoute::Workbench(
                    crate::ui::workbench::WorkbenchTabId::Files,
                ))
            } else {
                (suite == "matter-detail-fenced-worktree")
                    .then(|| RightPanelRoute::MatterDetail("old-61".into()))
            },
            settings_section: settings.then_some(if suite == "r25-providers" {
                SettingsSection::Providers
            } else if suite == "r26-remote-pairing-confirm" {
                SettingsSection::Remote
            } else if matches!(suite, "r25-security" | "r26-security-and-main-regression") {
                SettingsSection::Rules
            } else if suite == "r25-usage" {
                SettingsSection::Usage
            } else if suite == "r23-appearance" {
                SettingsSection::Appearance
            } else if suite == "tahoe-fast-mode-routing" {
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
    if suite == "r29-processing-runtime" {
        use serde_json::json;
        composer_capture::prepare_actions(s, dir);
        let ws = s.bots[1].workspace_id.clone();
        let c = s.conversations.get_mut(&ws).unwrap();
        c.active_runtime = Some(crate::rpc::RuntimeBinding {
            kind: "acp".into(),
            acp_product_id: Some("antigravity_acp".into()),
            model: Some("Gemini Neon".into()),
            ..Default::default()
        });
        c.messages.push(crate::rpc::ConversationMessage {
            id: "last".into(),
            role: crate::rpc::ConversationRole::Assistant,
            content: "版本号已核对。".into(),
            details: crate::rpc::conversation::ReplyDetails {
                context_used: Some(9000),
                context_size: Some(100000),
                ..Default::default()
            },
            ..Default::default()
        });
        c.messages.push(crate::rpc::ConversationMessage {
            id: "next".into(),
            role: crate::rpc::ConversationRole::User,
            content: "请继续核对安装步骤。".into(),
            ..Default::default()
        });
        crate::state::merge_bot_activity(s,crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"turnId":"live","replyTo":["next"],"runtime":{"kind":"acp","acpProductId":"antigravity_acp"},"phase":"thinking","revision":1})).unwrap());
        return;
    }
    if suite.starts_with("r29-matter-") {
        prepare_r28(s, dir, suite);
        s.column_widths = Some([240, 412]);
        let d = s.matter_details.get_mut("r28").unwrap();
        use serde_json::json;
        d.created_at = "2026-12-22T07:12:00Z".into();
        d.revision = 6;
        d.title = "排查水下双腿整段消失并验证膝踝定位".into();
        d.goal = "修复水下可见膝踝漏检与漂移，用原视频输出同帧对比。".into();
        d.done_means = [
            "定位单脚出框导致双侧下肢消失的代码根因",
            "在隔离工作树拆分左右下肢独立追踪",
            "输出修复前后同帧对比报告",
        ]
        .map(String::from)
        .into();
        d.criterion_status = ["met", "met", "open"].map(String::from).into();
        d.spec_markdown="竖屏水下场景，人物正面双腿外展屈膝。画面右脚部分出框时，上身有骨架，双侧从髋以下消失。\n\n在授权项目根核实原片 `girl_tank_90s_refined.mp4`，检查置信度、裁剪映射与时序过滤，优先保证可见膝、小腿和脚踝独立稳定追踪。".into();
        d.close_preview_verified = true;
        d.closing_blockers = vec![crate::rpc::MatterClosingBlocker::MissingAcceptance];
        let w = d.worktree_facts.as_mut().unwrap();
        w.dirty_count = 4;
        w.branch = Some("fix/pose-leg-recovery".into());
        d.runs[0].role_label = "修复下肢独立追踪并生成对比".into();
        d.runs.push(crate::rpc::MatterRunItem {
            run_id: "finished".into(),
            session_id: "previous".into(),
            state: "done".into(),
            role_label: "原片 6 时间点抽帧与膝踝置信度采样".into(),
            summary: "已确认 14s–38s 右脚边缘出框触发置信度过滤，双侧髋以下关键点被连带清空。"
                .into(),
            ..Default::default()
        });
        d.run_times.insert(
            "finished".into(),
            ("2026-12-22T07:14:00Z".into(), "2026-12-22T07:18:00Z".into()),
        );
        d.run_times.insert(
            "r28-0".into(),
            ("2026-12-22T07:24:00Z".into(), String::new()),
        );
        d.evidence_refs = vec![
            "leg-check/comparison.html".into(),
            "girl_tank_90s_refined.mp4".into(),
        ];
        d.activities = crate::rpc::decode_matter_events(&json!({"events":[
         {"seq":3,"kind":"worktree_created","body":"已挂载工作树 fix/pose-leg-recovery","createdAt":"2026-12-22T07:19:00Z"},
         {"seq":4,"kind":"progress","authorRole":"bot","createdAt":"2026-12-22T07:21:00Z","body":"根因已确认。后处理把左右脚成对可见写成了硬性条件，当右脚出框导致单侧脚踝置信度跌破 0.35 时，整组 6 个关键点都会被清空。已在隔离工作树拆分左右腿独立追踪，保留可见的膝盖与小腿骨架。正在渲染同帧对比，接下来会逐帧核对遮挡和恢复时的表现。"}]}));
        if suite.ends_with("needsyou") {
            d.decision_source = json!({"gateId":"pick","createdAt":"2026-12-22T07:25:00Z","questions":[
        {"questionId":"a","prompt":"单侧脚踝出框时，采用哪种呈现策略？","allowFreeText":false,"options":[{"id":"1","label":"保留可见膝盖和小腿，仅隐藏出框脚踝","recommended":true},{"id":"2","label":"用低透明度虚线外推估计位置"}]},
        {"questionId":"b","prompt":"对比报告生成后，是否合入主工作区？","allowFreeText":false,"options":[{"id":"3","label":"先查看对比报告再决定","recommended":true},{"id":"4","label":"回归通过后合入"}]}]});
            d.open_gate = crate::rpc::matter::decode_gate(&d.decision_source, &d.matter_id);
        }
        return;
    }
    if suite.starts_with("r28-") {
        prepare_r28(s, dir, suite);
        return;
    }
    if suite.starts_with("r26-") || suite == "r27-engine-delete" {
        r26(s, suite);
        return;
    }
    if (suite.starts_with("engines-")
        || matches!(
            suite,
            "r25-providers"
                | "r25-security"
                | "r25-usage"
                | "r25-omp"
                | "r23-appearance"
                | "tahoe-settings"
                | "tahoe-runtime-unready-guide"
        ))
        || matches!(
            suite,
            "r25-quota"
                | "quota-masonry"
                | "r23-quota-refresh"
                | "tahoe-usage-loading"
                | "tahoe-usage-antigravity-stats"
        )
    {
        apply_wave4_verification_fixture(s);
        crate::state_wave4::catalog_fixture(&mut s.runtime_directory);
        if suite == "r25-providers" {
            s.providers.swap(0, 1);
            s.providers[0].budget_currency = "USD".into();
            s.providers[0].monthly_budget_limit = Some("60.00".into());
        }
        if suite == "tahoe-runtime-unready-guide" {
            crate::state_wave4::unready_fixture(&mut s.runtime_directory);
        }
        if matches!(
            suite,
            "r25-quota"
                | "quota-masonry"
                | "r23-quota-refresh"
                | "tahoe-usage-loading"
                | "tahoe-usage-antigravity-stats"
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
            if suite == "r25-quota" {
                channels.truncate(4);
                let mut extra = channels[3].clone();
                extra.id = "subscription".into();
                extra.channel_id = "subscription".into();
                extra.name = "ChatGPT 订阅".into();
                channels.push(extra);
                channels.remove(2);
                for card in channels.iter_mut() {
                    card.windows.truncate(2);
                    for (window, key) in card.windows.iter_mut().zip(["credit_5h", "credit_weekly"])
                    {
                        window.id = key.into();
                        window.label = key.into();
                    }
                }
            }
            if suite == "r23-quota-refresh" {
                let mut extra = channels[3].clone();
                extra.id = "deepseek".into();
                extra.name = "DeepSeek".into();
                extra.channel_id = "deepseek".into();
                extra.windows.truncate(1);
                channels.push(extra);
                s.usage_state.quota_loading = true;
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
    if suite == "r25-tray" {
        apply_wave5_verification_fixture(s);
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
    if suite.starts_with("r23-") || suite.starts_with("r24-") || suite.starts_with("r25-") {
        if suite == "r23-peer" {
            s.bots[0].profile.display_name = "大皮".into();
            s.bots[0].name = Some("大皮".into());
        }
        let bot = &mut s.bots[1];
        let (name, theme) = match suite {
            "r23-peer" => ("Peer", crate::ui::cat_avatar::CatBgTheme::Indigo),
            "r23-research" => ("技术调研", crate::ui::cat_avatar::CatBgTheme::Amber),
            _ => ("大皮", crate::ui::cat_avatar::CatBgTheme::Aqua),
        };
        bot.name = Some(name.into());
        bot.profile.display_name = name.into();
        bot.profile.avatar = Some(crate::rpc::BotAvatarModel::Generated {
            shape: if suite == "r23-research" {
                "ginger"
            } else {
                "star"
            }
            .into(),
            color: theme.color_key().into(),
            variant: None,
            head: None,
            neck: None,
            backdrop: None,
        });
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
    if suite.starts_with("tahoe-")
        || suite.starts_with("r23-")
        || suite.starts_with("r24-")
        || suite.starts_with("r25-")
    {
        s.global_pinned = true;
        s.pin_order = s
            .bots
            .iter()
            .take(if suite.starts_with("r25-") { 1 } else { 3 })
            .map(|b| b.roster_key())
            .collect();
        c.loaded = true;
        c.live_turn = None;
        c.has_older = false;
        let projection = s.projections.entry(ws.clone()).or_default();
        projection.archived_total = 65;
        projection.logical_conversation_id = logical.clone();
        projection.items=vec![serde_json::from_value(json!({"matterId":"review","title":"核对更新说明与安装包","presentation":{"phase":"running","tone":"active","badgeLabel":{"zh":"执行中","en":"Running"}}})).unwrap()];
    }
    match suite{
        "r25-font"=>{
        s.settings_state.body_font_size=18;
        s.settings_state.code_font_size=16;
        rows.push(json!({"kind":"agent_reply","id":"a1","replyTo":["u"],"content":"正文和代码现在可以分别调整字号。\n\n以下命令可以查看本次修改涉及的文件。\n\n```sh\ngit diff --stat\ngit status --short\n```"}));
        }
        "r25-timeline"=>{
         rows=vec![json!({"id":"u1","inputId":"input1","role":"user","content":"请核对一下安装包和命令行工具的签名。"}),json!({"id":"u2","inputId":"input2","role":"user","content":"检查完后，也帮我整理一份更新说明。","pending":"queued"})];
        }
        "r23-recovery"=>{rows=vec![json!({"role":"user","id":"failed","inputId":"failed-input","pending":"failed","attachments":[{"id":"video","kind":"unsupported","name":"wzths.mp4","size":482103}],"failure":{"causeCode":"CONVERSATION_ATTACHMENT_UNSUPPORTED","failureStage":"codex_turn"},"content":"能读到吗"})];}
        "r24-empty"|"tahoe-empty"|"r23-peer"|"r23-research"=>rows.clear(),
 "r23-chat"|"r23-process"=>{
 rows.push(json!({"kind":"agent_reply","id":"last","turnId":"previous","replyTo":["u"],"content":"已完成第一轮核对。\n\n- 安装包与命令行工具使用同一版本。\n- 新会话会沿用当前机器人的主题色。\n- 费用按公开目录估算，订阅等值仅供参考。","meta":{"durationMs":699300,"usage":{"inputTokens":600000,"cacheReadTokens":7500000,"cacheWriteTokens":0,"outputTokens":72300,"estimatedCost":"4.0095","currency":"USD","costSource":"subscription_equivalent"}}}));
 rows.push(json!({"id":"next","role":"user","content":"再检查一下两种主题下的阅读效果。"}));
 }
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
        "r24-quote"=>{
            let excerpt = "### 1. 桌面端「**待清理工作目录**」\n- 按 __ADR__ 核对 `worktree` 的使用状态，保留未提交的文件、正在进行的任务及相关记录。";
            rows.push(json!({"id":"source","kind":"agent_reply","content":excerpt}));
            rows.push(json!({"id":"quote","role":"user","content":"好","quoteRefs":["source",excerpt]}));
            c.draft_quote = Some(crate::rpc::QuoteReference {message_id:"source".into(), sender_name:"大皮".into(),excerpt:excerpt.into()});
        }
        "r24-scroll"=>{
            rows.clear();
            for (i,topic) in ["文档目录","引用来源","移动端布局","键盘导航","离线阅读","历史记录","搜索结果","资源预览"].iter().enumerate(){
                rows.push(json!({"id":format!("u{i}"),"role":"user","content":format!("请核对{topic}，按优先级列出建议。")}));
                rows.push(json!({"id":format!("a{i}"),"kind":"agent_reply","replyTo":[format!("u{i}")],"content":format!("### {}. {topic}\n\n保留当前阅读位置，返回时仍可从上次停下的段落继续。正文和标题需要在两种主题下保持清晰，尤其要检查长段落换行与表格的列宽。\n\n- 从目录打开指定章节，核对首段和末段。\n- 切换窗口尺寸后重新检查段落位置。\n- 返回原文，确认选区和草稿保持不变。\n\n| 检查项 | 验收要点 | 优先级 |\n| --- | --- | --- |\n| 页面跳转 | 保持阅读位置 | 高 |\n| 长文阅读 | 表格与标题完整 | 高 |\n| 主题切换 | 字迹和图标清晰 | 中，随版本复核 |",i+1)}));
            }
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
    c.messages = crate::rpc::decode_read_conversation(&json!({"messages":rows}))
        .messages
        .into();
    if suite == "r25-timeline" {
        let origin = chrono::Utc::now().timestamp_millis() - 589300;
        c.messages[0].timestamp_label = "10:48".into();
        c.messages[1].timestamp_label = "10:57".into();
        let a=crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"turnId":"a1","phase":"responding","revision":1,"startedAtMs":origin,
      "modelSpans":[{"offsetMs":0,"durationMs":11500}],
      "segments":[{"id":"s1","name":"read_file","startedAtMs":origin+11500,"durationMs":800,"status":"succeeded"},
      {"id":"s2","name":"search_files","startedAtMs":origin+12300,"durationMs":800,"status":"succeeded"},
      {"id":"s3","name":"read_file","startedAtMs":origin+13100,"durationMs":800,"status":"succeeded"},
      {"id":"s4","name":"run_command","startedAtMs":origin+13900,"status":"running"}],
      "replyTo":["u1"],"replyText":"安装包和命令行工具的版本一致。我正在核对签名和文件完整性，稍后会把检查结果列在这里。"})).unwrap();
        crate::state::merge_bot_activity(s, a);
        let rows = &mut s.conversations.get_mut(&ws).unwrap().messages;
        assert_eq!(rows[1].id, "live:a1");
        rows[1].timestamp_label = "10:49".into();
    } else if matches!(suite, "r23-chat" | "r23-process") {
        let mut a=crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"turnId":"current","phase":"responding","revision":5,"elapsedMs":10300,"modelSpans":[{"offsetMs":0,"durationMs":2500},{"offsetMs":4500,"durationMs":1100}],"replyTo":["next"],"replyText":"正在核对正文与代码块的对比度。","runtimeContextUsage":{"used":97580,"size":1048576}})).unwrap();
        for (i, tool) in [
            "read_file",
            "search_files",
            "read_file",
            "query_git",
            "read_file",
        ]
        .into_iter()
        .enumerate()
        {
            a.steps.push(crate::rpc::QuietStepItem {
                id: format!("step{i}"),
                tool_name: tool.into(),
                duration_ms: Some(870 + i as u64 * 80),
                status: match i {
                    4 => crate::rpc::QuietStepStatus::Running,
                    2 => crate::rpc::QuietStepStatus::Failed,
                    _ => crate::rpc::QuietStepStatus::Done,
                },
                ..Default::default()
            });
        }
        crate::state::merge_bot_activity(s, a);
    } else if suite == "composer-busy-queue" {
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

fn r26(s: &mut crate::state::RuntimeSnapshot, suite: &str) {
    use crate::rpc::{ConversationCard, RemotePairingSession};
    use crate::state_wave4::Installation;
    apply_wave4_verification_fixture(s);
    let dir = &mut s.runtime_directory;
    match suite {
        "r26-engine-install-live" => {
            crate::state_wave4::catalog_fixture(dir);
            s.installation = Some(Installation::Running("claude_code".into(), None, None));
            s.install_log.phase = "installing_package".into();
            s.install_log.lines = [
                "正在准备隔离安装目录",
                "已检查本机安装工具",
                "正在安装 Claude Code",
                "正在解析软件包依赖",
            ]
            .map(String::from)
            .into();
        }
        "r26-engine-auth-login-guide" | "r27-engine-delete" => {
            let mut e = dir.entries[2].clone();
            e.kind = "claude_code".into();
            e.acp_product_id = None;
            e.instance_id = "claude-example".into();
            e.display_name = "Claude Code".into();
            e.admitted = false;
            e.cli_missing = false;
            e.managed_install_supported = true;
            e.status_label = "需登录".into();
            e.probe_state = "auth_required".into();
            e.diagnostic = Some("auth_required".into());
            e.catalog_unverified = true;
            e.binary_path = Some(
                "~/.peer-agent/runtimes/managed/claude_code/latest/node_modules/.bin/claude".into(),
            );
            e.resolved_path =
                Some("~/.peer-agent/runtimes/managed/claude_code/latest/bin/claude.exe".into());
            e.effective_config = Some(("~/.claude".into(), "default".into()));
            e.version_label = "2.1.354".into();
            dir.configured.push(serde_json::json!({"instanceId":e.instance_id,"manifestId":"claude_code","binaryPath":e.binary_path,"authMode":"byos","enabled":true}));
            dir.entries.retain(|r| r.kind != "claude_code");
            dir.entries.insert(0, e);
        }
        "r26-remote-pairing-confirm" => {
            s.remote_access.enabled = true;
            s.remote_access.listening = true;
            s.remote_access.unavailable = false;
            s.remote_access.active_pairing = Some(RemotePairingSession {
                pairing_id: "sample-only".into(),
                uri: "peer://pair?demo=offline&expires=0".into(),
                fingerprint_6digit: "418 725".into(),
                expires_in_secs: 150,
                confirmed: false,
            });
            s.remote_access.confirmation = Some("pending-example".into());
        }
        "r26-approval-and-gate" | "r26-group-followup-stop" | "r26-main-align" => {
            crate::state::apply_wave3_verification_fixture(s);
            let idx = s.bots.iter().position(|b| b.is_global()).unwrap_or(0);
            s.bots.swap(0, idx);
            let ws = s.bots[0].workspace_id.clone();
            let Some(c) = s.conversations.get_mut(&ws) else {
                return;
            };
            c.draft_quote = None;
            c.draft_attachments.clear();
            if suite == "r26-approval-and-gate" {
                c.pending = std::sync::Arc::new(vec![crate::state::approvals::Pending {
                    id: "example".into(),
                    session: String::new(),
                    title: "工具审批 · 写入文件".into(),
                    review: "在当前项目创建 release-notes.md".into(),
                    policy: serde_json::json!(1),
                    actions: vec!["allow_once".into(), "allow_always".into(), "deny".into()],
                    obligation: false,
                    upload: false,
                }]);
                if let Some(mut row) = c.messages.last().cloned() {
                    row.content = "请确认发布选项和文件写入权限。".into();
                    row.quiet_steps.clear();
                    if let Some(ConversationCard::DecisionGate(gate)) = row.cards.first_mut() {
                        gate.prompt = "1 / 2  是否启用离线缓存？".into();
                        let mut next = gate.clone();
                        next.prompt = "2 / 2  如何展示预览？".into();
                        next.question_id = "preview".into();
                        for (o, label) in next
                            .options
                            .iter_mut()
                            .zip(["直接展示预览", "点击后加载预览"])
                        {
                            o.label = label.into();
                        }
                        row.cards.push(ConversationCard::DecisionGate(next));
                    }
                    c.messages.replace(vec![row]);
                }
            } else if suite == "r26-group-followup-stop" {
                use base64::Engine;
                let pixels: Vec<u8> = (0..160 * 96)
                    .flat_map(|i| {
                        let x = i % 160;
                        let y = i / 160;
                        if y > 68 - x / 5 {
                            [32, 93, 87, 255]
                        } else if y > 25 + x / 4 {
                            [86, 147, 143, 255]
                        } else {
                            [203, 226, 220, 255]
                        }
                    })
                    .collect();
                let data = base64::engine::general_purpose::STANDARD
                    .encode(nsh_core::image::rgba_png(160, 96, &pixels));
                let msg = &mut c.messages[0];
                msg.role = crate::rpc::ConversationRole::User;
                msg.attachments = vec![crate::rpc::ComposerAttachmentPayload {
                    id: "landscape".into(),
                    name: "配色.png".into(),
                    mime_type: "image/png".into(),
                    kind: crate::rpc::AttachmentKind::Image,
                    data_url: Some(format!("data:image/png;base64,{data}")),
                    ..Default::default()
                }];
                if let Some(g) = s.group_threads.get_mut("grp-v020-train") {
                    let mut human = g.events[0].clone();
                    human.text = "请按这张图的色调调整封面。".into();
                    human.attachments = vec![crate::rpc::group::GroupImage {
                        workspace_id: ws,
                        message_id: msg.id.clone(),
                        attachment_id: "landscape".into(),
                    }];
                    let mut q = g.events[1].clone();
                    q.turn_id = Some("gturn-1".into());
                    q.kind = crate::rpc::GroupEventKind::TurnState;
                    q.turn_state = Some("waiting_input".into());
                    q.question_id = Some("color".into());
                    q.text = "封面需要保留原来的标题位置吗？".into();
                    q.author_kind = crate::rpc::GroupEventAuthorKind::Bot;
                    g.active_turn_id = q.turn_id.clone();
                    g.streaming_bot_ids = q.author_bot_id.clone().into_iter().collect();
                    g.events.replace(vec![human, q]);
                }
            }
        }
        _ => {}
    }
}

fn prepare_r28(s: &mut crate::state::RuntimeSnapshot, dir: &Path, suite: &str) {
    use crate::rpc::{MatterDetailSnapshot, MatterRunItem, MatterWorktreeFacts, RuntimeBinding};
    use serde_json::json;
    if suite == "r28-engines-acp-connected-and-ready" {
        r26(s, "r26-engine-auth-login-guide");
        let d = &mut s.runtime_directory;
        d.entries.truncate(1);
        for (id, name, ready, models, version) in [
            ("pi", "Pi", false, 0, ""),
            ("opencode", "OpenCode", false, 0, "2.6.6"),
            ("cursor_agent", "Cursor Agent", true, 0, "2026.12.15"),
            ("antigravity_acp", "Google Antigravity", false, 8, "1.6.2"),
        ] {
            let mut e = d.entries[0].clone();
            e.instance_id = id.into();
            e.kind = "acp".into();
            e.acp_product_id = Some(id.into());
            e.display_name = name.into();
            e.admitted = true;
            e.diagnostic = None;
            e.probe_state = if ready { "ready" } else { "connected" }.into();
            e.status_label = if ready { "已就绪" } else { "已连接" }.into();
            e.auth_mode_label = if ready {
                "使用引擎账号"
            } else {
                "ACP 外部鉴权 · 握手已通过"
            }
            .into();
            e.binary_path = Some(format!("/usr/local/bin/{id}"));
            e.resolved_path = e.binary_path.clone();
            e.config_dir = None;
            e.effective_config = None;
            e.version_label = version.into();
            e.protocol_label = "ACP 协议".into();
            e.models = [
                "Gemini Pro",
                "Gemini Flash",
                "Gemini Flash Lite",
                "Gemini Pro High",
                "Gemini Pro Low",
                "Claude Sonnet",
                "Claude Opus",
                "Gemma",
            ]
            .iter()
            .take(models)
            .map(|m| m.to_string())
            .collect();
            e.catalog_unverified = !ready;
            d.configured.push(json!({"instanceId":id,"manifestId":id,"enabled":true,"authMode":"byos","binaryPath":e.binary_path}));
            d.entries.insert(0, e);
        }
        return;
    }
    composer_capture::prepare_actions(s, dir);
    let ws = s.bots[1].workspace_id.clone();
    if suite == "r28-link-notice" {
        s.command_error = Some("未找到文件：worktree_fences.rs，请检查工作区和文件路径。".into());
        return;
    }
    if suite == "r28-composer-auto-model-acp" {
        let e = &mut s.runtime_catalog.engines[1];
        e.kind = "acp".into();
        e.instance_id = Some("pi".into());
        e.id = "pi".into();
        e.acp_product_id = Some("pi".into());
        e.admitted = true;
        e.display_name = "Pi".into();
        e.models.clear();
        e.supported_efforts.clear();
        s.conversations.get_mut(&ws).unwrap().active_runtime = Some(RuntimeBinding {
            kind: "acp".into(),
            instance_id: e.instance_id.clone(),
            acp_product_id: e.acp_product_id.clone(),
            ..Default::default()
        });
        return;
    }
    let path = "/workspace/release-notes".to_owned();
    let r = MatterRunItem {
        session_id: "r28-run".into(),
        run_id: "r28-0".into(),
        worker_conversation_id: Some("worker-r28".into()),
        role_label: "文档核对".into(),
        state: "running".into(),
        model: Some("Gemini Pro".into()),
        executor_kind: "acp".into(),
        manifest_id: Some("antigravity_acp".into()),
        worktree_path: Some(path.clone()),
        base_sha: Some("fe244e2".into()),
        summary: "版本号已核对，归档检查进行中。".into(),
        ..Default::default()
    };
    let events = crate::rpc::matter::decode_matter_events(&json!({"events":[
    {"seq":1,"kind":"question","body":"发布说明需要覆盖哪些平台？","authorRole":"worker","blocking":true},
    {"seq":2,"kind":"reply","body":"请覆盖 macOS、Windows 和 Linux。","authorRole":"bot"},
    {"seq":3,"kind":"needs_you","body":"是否保留旧版本升级步骤？","authorRole":"bot"},
    {"seq":4,"kind":"decision_answered","body":"保留，并单列注意事项。","authorRole":"user"},
    {"seq":5,"kind":"submission","body":"第一轮检查已提交。","authorRole":"worker","artifactPath":"report.md"},
    {"seq":6,"kind":"revision_request","body":"补充第二轮核对","authorRole":"bot","payload":{"mustFix":["补充离线安装步骤"],"evidenceRefs":["README.md"]}}
    ]}));
    s.matter_details.insert(
        "r28".into(),
        MatterDetailSnapshot {
            workspace_id: ws,
            matter_id: "r28".into(),
            number: 5,
            title: "核对发布说明与安装步骤".into(),
            goal: "核对双语说明、版本号和归档，整理检查报告。".into(),
            spec_markdown: "逐项核对安装步骤，并标注缺少说明的平台。".into(),
            activities: events,
            runs: vec![r],
            status: "running".into(),
            worktree_facts: Some(MatterWorktreeFacts {
                worktree_path: Some(path),
                base_ref: Some("main".into()),
                branch: Some("review/release-notes".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
}
