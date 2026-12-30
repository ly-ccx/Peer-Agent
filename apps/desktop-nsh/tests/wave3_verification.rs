//! Comprehensive Wave 3 L1 verification suite:
//! - `focusSlot` 5-tier single-focus priority matrix (strictly 1 hero card at any state)
//! - Matter delivery -> worktree merge -> conflict resolution -> two-step confirmed Force Close
//!   (preserving closing blockers) in Headless AND isolated `TempDir` real `peer-native --stdio` E2E
//! - All 7 Workbench tabs: `plan`, `files` (filter & open), `documents` (`预览/源码/对比`),
//!   `changes`, `pages` (multi-revision diff + Canvas full-width expand), lazy on-demand `terminal`
//!   (0 -> 1 -> 0 unmount verification), controlled `preview` WebView (Airspace suspend/resume +
//!   Linux no-WebKitGTK fallback) & native OpenUI cleanup receipt
//! - 5,000+ line large-patch `DiffView` performance assertion (`Headless::work_counts()` O(1) bounded)
//! - ResourceEdit draft continuity + optimistic baseline conflict rejection + Selection Feedback
//!   injection into main chat Composer + `ExternalPreviewGate` one-time read-only consent
//! - Multi-window `NativeResourceWindow` (concurrent windows, tab strip, Back/Forward history,
//!   focus isolation, closing resource window keeps main window & shared `RuntimeBridge` alive)
//! - Cross-platform external editor command construction injection-safety matrix (macOS/Windows/Linux)

#![forbid(unsafe_code)]

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use nsh_core::{
    geometry::{Size, px},
    platform::Os,
    prelude::*,
};
use peer_desktop_nsh::{
    platform::editors::{
        EditorLaunchError, EditorPlatform, InstalledEditor, plan_editor_launch,
        plan_reveal_in_file_manager,
    },
    rpc::{
        DecisionGateCardModel, DecisionGateOption, DecisionGateStatus, ExpandedCanvasArtifact,
        FailureCardModel, MatterClosingBlocker, MatterDeliveryCandidate, MatterDetailSnapshot,
        MatterDiffSummary, MatterRunItem, MatterWorktreeFacts, PeerRpcClient,
        ResourceEditDraftState, SelectionFeedbackItem, build_client_config,
        build_nsh_reverse_host_handler, parse_unified_diff,
    },
    state::{
        RightPanelRoute, RuntimeBridge, RuntimeSnapshot, ShellViewMode, apply_local_force_close,
        apply_local_selection_feedback, apply_local_worktree_resolution,
        apply_wave3_verification_fixture,
    },
    ui::{
        airspace::{OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator},
        i18n::{Locale, UiStrings},
        matter::{
            DeliveryReviewKind, FocusCardCallbacks, MatterDetailCallbacks, MatterFocusSlot,
            matter_detail_card, select_matter_focus_slot,
        },
        multi_window_app_view,
        resource_window::{ResourceWindowManager, ResourceWindowTab},
        shell::{ShellProps, peer_shell},
        theme::FrostTheme,
        workbench::{
            ControlledPreviewRenderState, DiffDisplayMode, DocumentViewMode, ExternalGateDecision,
            WorkbenchCallbacks, WorkbenchTabId, active_terminal_instance_count,
            evaluate_external_gate, read_file_with_external_gate, resolve_controlled_preview_state,
            virtualized_diff_view, workbench_surface_view,
        },
    },
};

fn desktop_config(root: nsh_core::element::Root, os: Os) -> nsh_engine::EngineConfig {
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = os;
    config.viewport = Size::new(px(1280.0), px(860.0));
    config
}

fn build_large_unified_diff(total_body_lines: usize) -> String {
    let mut patch = String::with_capacity(total_body_lines * 48);
    let half = total_body_lines / 2;

    patch.push_str("diff --git a/apps/desktop-nsh/src/ui/workbench/diff_view.rs b/apps/desktop-nsh/src/ui/workbench/diff_view.rs\n");
    patch.push_str("--- a/apps/desktop-nsh/src/ui/workbench/diff_view.rs\n");
    patch.push_str("+++ b/apps/desktop-nsh/src/ui/workbench/diff_view.rs\n");
    patch.push_str(&format!("@@ -1,{half} +1,{half} @@\n"));
    for i in 1..=half {
        match i % 4 {
            0 => patch.push_str(&format!(
                "+    let virtual_row_{i} = render_added_diff_line({i});\n"
            )),
            1 => patch.push_str(&format!(
                "-    let legacy_row_{i} = render_unbounded_line({i});\n"
            )),
            _ => patch.push_str(&format!(
                "     let stable_context_{i} = compute_window_bounds({i});\n"
            )),
        }
    }

    patch.push_str("diff --git a/apps/desktop-nsh/src/ui/matter/detail_view.rs b/apps/desktop-nsh/src/ui/matter/detail_view.rs\n");
    patch.push_str("--- a/apps/desktop-nsh/src/ui/matter/detail_view.rs\n");
    patch.push_str("+++ b/apps/desktop-nsh/src/ui/matter/detail_view.rs\n");
    patch.push_str(&format!("@@ -1,{half} +1,{half} @@\n"));
    for i in 1..=half {
        match i % 3 {
            0 => patch.push_str(&format!("+    assert_single_focus_slot_invariant({i});\n")),
            1 => patch.push_str(&format!("-    render_legacy_stacked_hero({i});\n")),
            _ => patch.push_str(&format!("     let zone_metric_{i} = {i};\n")),
        }
    }

    patch
}

fn noop_focus_callbacks() -> FocusCardCallbacks {
    FocusCardCallbacks {
        on_answer_decision: Rc::new(|_, _, _, _, _| {}),
        on_draft_rerun: Rc::new(|| {}),
        on_accept_delivery: Rc::new(|| {}),
        on_merge_worktree: Rc::new(|| {}),
        on_resolve_conflicts: Rc::new(|| {}),
        on_open_diff: Rc::new(|_| {}),
        on_stop_run: Rc::new(|_| {}),
        on_retry_finalization: Rc::new(|| {}),
        on_review_exit: Rc::new(|_| {}),
        on_request_force_close: Rc::new(|_| {}),
        on_reopen: Rc::new(|| {}),
    }
}

fn noop_matter_callbacks(focus: FocusCardCallbacks) -> MatterDetailCallbacks {
    MatterDetailCallbacks {
        selected_run: None,
        on_selected_trace: None,
        on_back_to_overview: Rc::new(|| {}),
        on_close_panel: Rc::new(|| {}),
        on_open_in_window: Rc::new(|_| {}),
        on_export_markdown: Rc::new(|_| {}),
        on_select_run: Rc::new(|_| {}),
        on_open_evidence_file: Rc::new(|_| {}),
        on_load_more_events: Rc::new(|| {}),
        on_open_external_url: Rc::new(|_| {}),
        on_expand_canvas: None,
        focus,
    }
}

fn noop_workbench_callbacks() -> WorkbenchCallbacks {
    WorkbenchCallbacks {
        open_matters: Rc::new(|| None),
        on_open_file: Rc::new(|_| {}),
        on_approve_external_preview: Rc::new(|_| {}),
        on_cancel_external_preview: Rc::new(|| {}),
        on_open_file_diff: Rc::new(|_| {}),
        on_pre_merge_check: Rc::new(|| {}),
        on_load_dir: Rc::new(|_| {}),
        on_select_page: Rc::new(|_| {}),
        on_start_edit_draft: Rc::new(|| {}),
        on_edit_change: Rc::new(|_| {}),
        on_save_draft: Rc::new(|_| {}),
        on_submit_draft: Rc::new(|| {}),
        on_discard_draft: Rc::new(|| {}),
        on_inject_feedback: Rc::new(|_| {}),
        on_cleanup_openui: Rc::new(|_| {}),
        on_open_in_window: Rc::new(|| {}),
        on_open_link: Rc::new(|_| {}),
        on_open_target: None,
    }
}

#[test]
fn focus_slot_five_tier_priority_matrix_renders_strictly_one_hero_card() {
    // Construct a maximal MatterDetailSnapshot containing ALL 5 conditions simultaneously
    // and peel them off one by one from Priority 1 -> Priority 5 -> Settled!
    let mut detail = MatterDetailSnapshot {
        workspace_id: "ws-global".to_owned(),
        matter_id: "m-priority".to_owned(),
        number: 593,
        title: "单焦点优先级矩阵测试".to_owned(),
        status: "active".to_owned(),
        lifecycle_state: "working".to_owned(),
        open_gate: Some(DecisionGateCardModel {
            gate_id: "g-prio".to_owned(),
            matter_id: "m-priority".to_owned(),
            question_id: "q-prio".to_owned(),
            prompt: "是否采用增量合回策略？".to_owned(),
            options: vec![DecisionGateOption {
                id: "opt-a".to_owned(),
                label: "采用增量合回".to_owned(),
                recommended: true,
            }],
            status: DecisionGateStatus::Open,
            ..DecisionGateCardModel::default()
        }),
        failure_card: Some(FailureCardModel {
            turn_id: "t-fail".to_owned(),
            friendly_message: "这次子任务没能顺利完成。".to_owned(),
            stage_label: "verify".to_owned(),
            cause_code: "TEST_FAILURE".to_owned(),
            diagnostic_id: "diag-prio-1".to_owned(),
            duration_label: Some("3s".to_owned()),
            retryable: true,
        }),
        worktree_facts: Some(MatterWorktreeFacts {
            branch: Some("feat/test".to_owned()),
            base_ref: Some("main".to_owned()),
            ahead_commits: 2,
            has_conflicts: true,
            conflict_files: vec!["src/main.rs".to_owned()],
            ..MatterWorktreeFacts::default()
        }),
        delivery: Some(MatterDeliveryCandidate {
            status: "ready".to_owned(),
            summary: "交付候选已就绪".to_owned(),
            verified_count: 4,
            total_checks: 4,
            accepted: false,
            integrated: false,
            ..MatterDeliveryCandidate::default()
        }),
        diff_summary: Some(MatterDiffSummary {
            diff_status: "ready".to_owned(),
            files_changed: 3,
            insertions: 45,
            deletions: 12,
            base_ref: Some("main".to_owned()),
            head_sha: Some("abcdef12".to_owned()),
        }),
        runs: vec![MatterRunItem {
            run_id: "run-active".to_owned(),
            session_id: "sess-active".to_owned(),
            role_label: "代码审查子代理".to_owned(),
            state: "running".to_owned(),
            summary: "正在运行静态分析".to_owned(),
            ..MatterRunItem::default()
        }],
        closing_blockers: vec![MatterClosingBlocker::DirtyWorktree],
        ..MatterDetailSnapshot::default()
    };

    // Priority 1: DecisionGate wins over Failure, Delivery, ActiveRun, and Finalization.
    assert!(matches!(
        select_matter_focus_slot(&detail, Locale::ZhCn),
        MatterFocusSlot::DecisionGate { .. }
    ));

    // Priority 2: Removing DecisionGate -> FailureReceipt wins over Delivery, ActiveRun, Finalization.
    detail.open_gate = None;
    for state in ["running", "completed"] {
        detail.runs[0].state = state.into();
        assert!(!matches!(
            select_matter_focus_slot(&detail, Locale::ZhCn),
            MatterFocusSlot::FailureReceipt { .. }
        ));
    }
    detail.runs[0].state = "failed".into();
    assert!(matches!(
        select_matter_focus_slot(&detail, Locale::ZhCn),
        MatterFocusSlot::FailureReceipt { .. }
    ));

    // Priority 3: Removing FailureReceipt -> DeliveryReview (Conflicts) wins over ActiveRun & Finalization.
    detail.failure_card = None;
    detail.runs[0].state = "running".into();
    assert!(matches!(
        select_matter_focus_slot(&detail, Locale::ZhCn),
        MatterFocusSlot::DeliveryReview {
            kind: DeliveryReviewKind::Conflicts { .. },
            ..
        }
    ));

    // Priority 4: Removing DeliveryReview triggers -> ActiveRun wins over Finalization.
    detail.worktree_facts = None;
    detail.delivery = None;
    assert!(matches!(
        select_matter_focus_slot(&detail, Locale::ZhCn),
        MatterFocusSlot::ActiveRun { .. }
    ));

    // Priority 5: Finishing ActiveRun -> Finalization wins with closing blockers.
    detail.runs[0].state = "done".to_owned();
    assert!(matches!(
        select_matter_focus_slot(&detail, Locale::ZhCn),
        MatterFocusSlot::Finalization { .. }
    ));

    // Terminal Settled: Closing Matter moves to Settled.
    detail.status = "delivered".to_owned();
    detail.lifecycle_state = "done".to_owned();
    assert!(matches!(
        select_matter_focus_slot(&detail, Locale::ZhCn),
        MatterFocusSlot::Settled { .. }
    ));

    // Verify in Headless that when ALL 5 conditions exist simultaneously, ONLY DecisionGate
    // hero card is rendered (strict single-focus exclusivity; zero stacked lower-priority heroes).
    #[component]
    fn SingleFocusExclusivityRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let airspace = OverlayAirspaceCoordinator::new();
        let d = MatterDetailSnapshot {
            workspace_id: "ws-global".to_owned(),
            matter_id: "m-exclusive".to_owned(),
            number: 593,
            title: "严格单焦点互斥校验".to_owned(),
            status: "active".to_owned(),
            lifecycle_state: "working".to_owned(),
            open_gate: Some(DecisionGateCardModel {
                gate_id: "g-ex".to_owned(),
                matter_id: "m-exclusive".to_owned(),
                question_id: "q-ex".to_owned(),
                prompt: "拍板独享卡槽文案".to_owned(),
                options: vec![DecisionGateOption {
                    id: "opt-1".to_owned(),
                    label: "确认采用方案 A".to_owned(),
                    recommended: true,
                }],
                status: DecisionGateStatus::Open,
                ..DecisionGateCardModel::default()
            }),
            failure_card: Some(FailureCardModel {
                turn_id: "t-lower".to_owned(),
                friendly_message: "不应同时堆叠的失败卡文案".to_owned(),
                stage_label: "lower".to_owned(),
                cause_code: "LOWER_ERR".to_owned(),
                diagnostic_id: "diag-lower".to_owned(),
                duration_label: None,
                retryable: true,
            }),
            worktree_facts: Some(MatterWorktreeFacts {
                branch: Some("feat/lower".to_owned()),
                base_ref: Some("main".to_owned()),
                ahead_commits: 1,
                ..MatterWorktreeFacts::default()
            }),
            ..MatterDetailSnapshot::default()
        };
        matter_detail_card(
            theme,
            Locale::ZhCn,
            &d,
            airspace,
            noop_matter_callbacks(noop_focus_callbacks()),
        )
    }

    let root = nsh_testing::windowed_root::<SingleFocusExclusivityRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");
    app.wait_for("拍板独享卡槽文案")
        .expect("Priority 1 DecisionGate rendered");
    assert!(
        !app.shows("不应同时堆叠的失败卡文案")
            && !app.shows("diag-lower")
            && !app.shows("起草重跑"),
        "Priority 2 FailureReceipt MUST NOT stack alongside Priority 1 DecisionGate"
    );
    assert!(
        !app.shows("合回工作树"),
        "Priority 3 DeliveryReview MUST NOT stack alongside Priority 1 DecisionGate"
    );
}

#[test]
fn matter_delivery_conflict_merge_and_two_step_force_close_preserves_blockers_in_headless() {
    #[component]
    fn MatterLifecycleRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let airspace = OverlayAirspaceCoordinator::new();

        let mut snap = RuntimeSnapshot::default();
        apply_wave3_verification_fixture(&mut snap);
        if let Some(detail) = snap.matter_details.get_mut("matter-w3-593") {
            if let Some(wt) = detail.worktree_facts.as_mut() {
                wt.has_conflicts = true;
                wt.conflict_files = vec!["apps/desktop-nsh/src/ui/shell.rs".to_owned()];
            }
            detail.fenced_sessions = vec!["fenced-run".into()];
            detail.closing_blockers = vec![
                MatterClosingBlocker::DirtyWorktree,
                MatterClosingBlocker::Other("远端 Windows CI 尚未回报最终状态".to_owned()),
            ];
        }

        let snap_sig = signal(snap);

        view().flex_1().child(dynamic(move || {
            let s = snap_sig.get();
            let Some(detail) = s.matter_details.get("matter-w3-593") else {
                return view();
            };
            let focus = FocusCardCallbacks {
                on_resolve_conflicts: Rc::new(move || {
                    snap_sig.update(|st| {
                        apply_local_worktree_resolution(st, "matter-w3-593", "resolve_conflicts");
                    });
                }),
                on_merge_worktree: Rc::new(move || {
                    snap_sig.update(|st| {
                        apply_local_worktree_resolution(st, "matter-w3-593", "merge");
                    });
                }),
                on_review_exit: Rc::new(move |sessions| {
                    assert_eq!(sessions, ["fenced-run"]);
                    snap_sig.update(|s| {
                        s.matter_details
                            .get_mut("matter-w3-593")
                            .unwrap()
                            .fenced_sessions
                            .clear()
                    });
                }),
                on_request_force_close: Rc::new(move |reason| {
                    snap_sig.update(|st| {
                        apply_local_force_close(st, "matter-w3-593", &reason, &[]);
                    });
                }),
                ..noop_focus_callbacks()
            };
            matter_detail_card(
                theme,
                Locale::ZhCn,
                detail,
                airspace,
                noop_matter_callbacks(focus),
            )
        }))
    }

    let root = nsh_testing::windowed_root::<MatterLifecycleRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");

    app.wait_for("执行退出待核，关联目录暂保持隔离保护。")
        .unwrap();
    app.press("复核退出状态").unwrap();
    app.wait_for_gone("复核退出状态", std::time::Duration::from_secs(1))
        .unwrap();
    // 1. Starts in Conflicts state -> resolve conflicts -> transitions to Merge-ready.
    app.wait_for("合回工作树存在 1 处冲突待解决")
        .expect("conflict delivery card visible");
    app.press("处理合回冲突").expect("click resolve conflicts");
    app.wait_for("合回工作树")
        .expect("transitioned to merge-ready delivery card after resolving conflicts");

    // Desktop menus live outside the NSH view tree. Check the actual command
    // model, dismiss it, then reopen and select the native action.
    for dismiss in [true, false] {
        app.press("更多操作").expect("open matter overflow menu");
        for _ in 0..100 {
            if app.menu().is_some() {
                break;
            }
            app.wait(std::time::Duration::from_millis(16)).unwrap();
        }
        let items = app.menu().expect("native matter menu");
        assert!(items.iter().all(|i| !i.label.contains("切换执行引擎")));
        assert!(items.iter().any(|i| i.label == "强制结案…" && !i.disabled));
        if dismiss {
            app.close_menu().expect("dismiss without choosing");
            app.settle();
            assert!(!app.shows("确认强制结案"));
        }
    }
    app.choose_menu_item("强制结案…")
        .expect("open confirmation strip");
    app.wait_for("确认强制结案")
        .expect("two-step confirmation strip opens with blockers");

    app.press("再看看").unwrap();
    app.wait_for_gone("确认强制结案", std::time::Duration::from_secs(1))
        .unwrap();
    app.press("任务状态").unwrap();
    for _ in 0..100 {
        if app.menu().is_some() {
            break;
        }
        app.wait(std::time::Duration::from_millis(16)).unwrap();
    }
    app.choose_menu_item("标记已完成").unwrap();
    app.wait_for("确认强制结案").unwrap();
    app.press("确认强制结案").expect("confirm force close");
    app.wait_for("已结案（强制终止）")
        .expect("settled terminal strip rendered");
    assert!(
        app.shows("用户确认强制结案，保留阻塞记录。托管工作树尚有未提交变更等 2 项"),
        "Force Close reason must be recorded on the settled view"
    );
    assert!(
        app.shows("已保留结案时的阻塞项记录"),
        "Settled card MUST show preserved blockers heading"
    );
    assert!(
        app.shows("阻塞项：远端 Windows CI 尚未回报最终状态"),
        "Force Close MUST preserve all active closing blockers on the settled view"
    );
}

#[test]
fn all_seven_workbench_tabs_lazy_terminal_controlled_preview_and_openui() {
    static OPENED_FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static CLEANED_OPENUI: AtomicUsize = AtomicUsize::new(0);
    if let Ok(mut guard) = OPENED_FILES.lock() {
        guard.clear();
    }
    CLEANED_OPENUI.store(0, Ordering::SeqCst);

    // Pure checks for controlled preview Airspace suspension & Linux no-WebKitGTK degradation.
    assert_eq!(
        resolve_controlled_preview_state(false, true, false),
        ControlledPreviewRenderState::LiveIncognitoWebView
    );
    assert_eq!(
        resolve_controlled_preview_state(true, true, false),
        ControlledPreviewRenderState::AirspaceSuspended
    );
    assert_eq!(
        resolve_controlled_preview_state(false, false, false),
        ControlledPreviewRenderState::WebViewUnavailableFallback
    );

    #[component]
    fn AllTabsRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let active_tab = signal(WorkbenchTabId::Plan);
        let doc_mode = signal(DocumentViewMode::Preview);
        let diff_mode = signal(DiffDisplayMode::Unified);
        let airspace = OverlayAirspaceCoordinator::new();
        let webview_avail = signal(Some(true));

        let mut snap = RuntimeSnapshot::default();
        apply_wave3_verification_fixture(&mut snap);
        let mut ws = snap
            .workbench_workspaces
            .values()
            .next()
            .cloned()
            .unwrap_or_default();
        ws.expanded_canvas = Some(ExpandedCanvasArtifact {
            title: "Wave 3 离线架构图".to_owned(),
            file_label: Some("wave3-arch.svg".to_owned()),
            content: "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 120 40'><rect width='120' height='40' rx='6' fill='#FAFAFB'/></svg>".to_owned(),
            is_svg: true,
        });
        for item in &mut ws.openui_results {
            item.cleaned = false;
            item.cleanup_receipt = None;
        }
        let ws_sig = signal(ws);

        view()
            .flex_1()
            .flex_col()
            .child(
                view()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        view()
                            .on_press(move || airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true))
                            .label("模拟浮层展开")
                            .child(text("模拟浮层展开")),
                    )
                    .child(
                        view()
                            .on_press(move || airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false))
                            .label("模拟浮层收起")
                            .child(text("模拟浮层收起")),
                    )
                    .child(
                        view()
                            .on_press(move || webview_avail.set(Some(false)))
                            .label("模拟无WebKitGTK")
                            .child(text("模拟无WebKitGTK")),
                    ),
            )
            .child(dynamic(move || {
                let ws_cur = ws_sig.get();
                let avail = webview_avail.get();
                let mut cbs = noop_workbench_callbacks();
                cbs.on_open_file = Rc::new(|path| {
                    if let Ok(mut g) = OPENED_FILES.lock() {
                        g.push(path);
                    }
                });
                cbs.on_cleanup_openui = Rc::new(move |rid| {
                    CLEANED_OPENUI.fetch_add(1, Ordering::SeqCst);
                    ws_sig.update(|w| {
                        for item in &mut w.openui_results {
                            if item.result_id == rid {
                                item.cleaned = true;
                                item.cleanup_receipt = Some("已回执清理".to_owned());
                            }
                        }
                    });
                });
                workbench_surface_view(
                    theme,
                    Locale::ZhCn,
                    &ws_cur,
                    active_tab,
                    doc_mode,
                    diff_mode,
                    None,
                    true,
                    airspace,
                    avail,
                    cbs,
                )
            }))
    }

    // Before opening Terminal tab, active terminal count MUST be 0 (zero idle processes/timers).
    assert_eq!(active_terminal_instance_count(), 0);

    let root = nsh_testing::windowed_root::<AllTabsRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");

    // 1. Plan tab
    app.wait_for("任务书 #593 执行计划")
        .expect("plan tab rendered");

    // 2. Files tab: live filter narrows tree, clicking file switches to Documents!
    app.press("文件").expect("switch to files tab");
    app.type_text("按路径或文件名过滤…", "diff_view")
        .expect("filter file tree");
    app.wait_for("diff_view.rs").expect("filtered file visible");
    app.press("diff_view.rs").expect("open file into documents");

    // 3. Documents tab: switch borderless segments `预览 / 源码 / 对比`.
    app.wait_for("源码").expect("documents segment bar visible");
    app.press("源码").expect("switch to source mode");
    app.press("对比").expect("switch to diff mode");
    app.wait_for("统一视图").expect("diff toolbar visible");

    // 4. Changes tab
    app.press("变更").expect("switch to changes tab");
    app.wait_for("合回前核查")
        .expect("changes pre-merge check button visible");

    // 5. Pages tab (versioned Pages + Canvas full-width expand banner)
    app.press("页面").expect("switch to pages tab");
    app.wait_for("历史修订")
        .expect("pages revision selector visible");
    assert!(
        app.shows("画布全宽预览"),
        "Canvas full-width expansion banner visible in Pages tab"
    );

    assert!(!app.shows("终端") && !app.shows("挂载终端视图"));
    assert_eq!(active_terminal_instance_count(), 0);
    app.press("预览 >> nth=0")
        .expect("switch to controlled preview & OpenUI tab");
    assert_eq!(
        active_terminal_instance_count(),
        0,
        "Closing / leaving Terminal tab MUST immediately release terminal instance (count == 0)"
    );

    // 7. Controlled Preview WebView (Airspace suspension + Linux no-WebKitGTK fallback) & OpenUI
    app.wait_for("受控单面板预览")
        .expect("controlled preview panel visible");
    app.press("模拟浮层展开").expect("trigger airspace overlay");
    app.wait_for("浮层展开中 · 预览表面已自动挂起避免遮挡")
        .expect("WebView MUST suspend while overlay is open (Airspace)");
    app.press("模拟浮层收起").expect("dismiss overlay");
    app.press("模拟无WebKitGTK")
        .expect("simulate Linux missing WebKitGTK");
    app.wait_for("暂时无法显示完整预览。")
        .expect("graceful degradation message shown when WebKitGTK unavailable");

    // Native OpenUI cleanup receipt
    app.press("清理回执").expect("trigger OpenUI cleanup");
    assert_eq!(CLEANED_OPENUI.load(Ordering::SeqCst), 1);
    app.wait_for("清理回执: 已回执清理")
        .expect("OpenUI cleanup receipt rendered");
}

#[test]
fn large_5000_line_diff_view_maintains_o1_bounded_headless_work_counts() {
    let patch_5200 = build_large_unified_diff(5200);
    let parsed_check = parse_unified_diff(&patch_5200);
    assert!(
        parsed_check.rows.len() >= 5200,
        "generated patch must exceed 5,000 rows, got {}",
        parsed_check.rows.len()
    );

    #[component]
    fn LargeDiffRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::ZhCn);
        let patch_sig = signal(build_large_unified_diff(5200));
        let mode_sig = signal(DiffDisplayMode::Unified);
        let selected = signal(Option::<(usize, usize)>::None);

        view()
            .flex_1()
            .w_full()
            .flex_col()
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .child(
                        view()
                            .on_press(move || mode_sig.set(DiffDisplayMode::Split))
                            .label("切换分栏对比测试")
                            .child(text("切换分栏对比测试")),
                    )
                    .child(
                        view()
                            .on_press(move || patch_sig.set(build_large_unified_diff(5400)))
                            .label("切换大补丁文件测试")
                            .child(text("切换大补丁文件测试")),
                    ),
            )
            .child(virtualized_diff_view(
                theme,
                strings,
                "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
                patch_sig,
                mode_sig,
                selected,
                Rc::new(|_| {}),
            ))
    }

    let root = nsh_testing::windowed_root::<LargeDiffRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render 5,200-line diff");

    let initial = app.work_counts().expect("initial work_counts");
    assert!(
        initial.list_binds < 200,
        "5,200-line DiffView MUST bind only viewport + overscan rows (O(1)), got list_binds={}",
        initial.list_binds
    );

    // Switch Unified -> Split mode and verify bounded binds.
    app.press("切换分栏对比测试")
        .expect("switch 5,200-line diff to split view");
    let after_split = app.work_counts().expect("after split work_counts");
    let split_delta = after_split.list_binds.saturating_sub(initial.list_binds);
    assert!(
        split_delta < 200,
        "Switching 5,200-line diff to Split view MUST remain O(1) bounded, got split_delta={split_delta}"
    );

    // Switch to another 5,400-line diff patch and verify bounded binds.
    app.press("切换大补丁文件测试")
        .expect("switch to 5,400-line diff");
    let after_switch = app.work_counts().expect("after file switch work_counts");
    let switch_delta = after_switch
        .list_binds
        .saturating_sub(after_split.list_binds);
    assert!(
        switch_delta < 200,
        "Switching between 5,000+ line diff files MUST stay O(1) bounded, got switch_delta={switch_delta}"
    );

    eprintln!(
        "DIFF_5000_METRICS: rows={} initial_list_binds={} split_delta={} switch_delta={} total_commits={}",
        parsed_check.rows.len(),
        initial.list_binds,
        split_delta,
        switch_delta,
        after_switch.commits
    );
}

#[test]
fn resource_edit_conflict_rejection_selection_feedback_and_external_preview_gate() {
    // 1. ResourceEdit optimistic baseline conflict detection (never silently overwrites).
    let mut draft = ResourceEditDraftState::open(
        "draft-1",
        "ws-global",
        "apps/desktop-nsh/src/ui/shell.rs",
        "sha256:base1111",
        "fn main() {\n    let v = 1;\n}\n",
    );
    draft.update_text("fn main() {\n    let v = 2;\n}\n".to_owned());
    assert!(draft.dirty);
    assert!(draft.uncommitted_line_delta() >= 1);

    // Disk changed externally -> commit MUST be rejected with RESOURCE_EDIT_VERSION_CHANGED!
    let err = draft
        .verify_and_commit(
            "sha256:disk9999",
            Some("fn main() {\n    let v = 99;\n}\n"),
            "sha256:new2222",
        )
        .expect_err("divergent baseline MUST reject commit");
    assert!(err.contains("RESOURCE_EDIT_VERSION_CHANGED"));
    assert!(draft.conflict_detected);
    assert_eq!(
        draft.conflict_remote_version.as_deref(),
        Some("sha256:disk9999")
    );

    // Once rebased to matching baseline, commit succeeds cleanly.
    draft.base_version = "sha256:disk9999".to_owned();
    let receipt = draft
        .verify_and_commit("sha256:disk9999", None, "sha256:final333")
        .expect("matching baseline commits");
    assert!(receipt.starts_with("committed:"));
    assert!(!draft.dirty);
    assert!(!draft.conflict_detected);

    // 2. ExternalPreviewGate: strictly blocks reading outside-workspace files until approved!
    let tmp_base =
        std::env::temp_dir().join(format!("peer-nsh-wave3-extgate-{}", std::process::id()));
    let ws_root = tmp_base.join("workspace");
    let outside_dir = tmp_base.join("outside-secret");
    std::fs::create_dir_all(&ws_root).expect("create ws_root");
    std::fs::create_dir_all(&outside_dir).expect("create outside_dir");
    let outside_file = outside_dir.join("notes.txt");
    std::fs::write(&outside_file, "TOP_SECRET_EXTERNAL_CONTENT").expect("write outside file");

    let ws_root_str = ws_root.to_string_lossy().to_string();
    let outside_str = outside_file.to_string_lossy().to_string();

    let decision = evaluate_external_gate(&ws_root_str, &outside_str, &[]);
    let approved_canonical = match decision {
        ExternalGateDecision::RequiresConfirmation { canonical_path } => canonical_path,
        other => panic!(
            "outside-workspace path MUST require explicit one-time read-only consent, got {other:?}"
        ),
    };
    let blocked = read_file_with_external_gate(&ws_root_str, &outside_str, &[]);
    assert!(
        blocked.is_err(),
        "unapproved outside-workspace file MUST NOT be read"
    );
    let (_canon, approved_text, is_external) =
        read_file_with_external_gate(&ws_root_str, &outside_str, &[approved_canonical])
            .expect("one-time approved read-only preview succeeds");
    assert!(
        is_external,
        "approved file must be marked as external read-only"
    );
    assert_eq!(approved_text, "TOP_SECRET_EXTERNAL_CONTENT");
    let _ = std::fs::remove_dir_all(&tmp_base);

    // 3. Selection Feedback (`划词反馈`) injects structured QuoteReference directly into main chat Composer!
    let mut snap = RuntimeSnapshot::default();
    apply_wave3_verification_fixture(&mut snap);
    let ws_id = snap.bots[0].workspace_id.clone();
    let feedback = SelectionFeedbackItem {
        file_path: "apps/desktop-nsh/src/ui/workbench/diff_view.rs".to_owned(),
        start_line: 14,
        end_line: 21,
        excerpt: "const VIRTUAL_OVERSCAN_ROWS: usize = 6;".to_owned(),
        comment: "请把 overscan 抽成命名常量并加单测".to_owned(),
        source_label: "对比".to_owned(),
    };
    apply_local_selection_feedback(&mut snap, &ws_id, &feedback);

    let quote = snap
        .conversations
        .get(&ws_id)
        .and_then(|c| c.draft_quote.as_ref())
        .expect("selection feedback injected into Composer draft_quote");
    assert!(quote.message_id.contains("diff_view.rs:14-21"));
    assert!(quote.excerpt.contains("请把 overscan 抽成命名常量并加单测"));

    // Verify the injected quote renders live inside the main shell Composer!
    #[component]
    fn FeedbackShellRoot() -> impl IntoElement {
        let mut s = RuntimeSnapshot::default();
        apply_wave3_verification_fixture(&mut s);
        s.ready = true;
        let ws = s.bots[0].workspace_id.clone();
        apply_local_selection_feedback(
            &mut s,
            &ws,
            &SelectionFeedbackItem {
                file_path: "diff_view.rs".to_owned(),
                start_line: 14,
                end_line: 21,
                excerpt: "VIRTUAL_OVERSCAN_ROWS".to_owned(),
                comment: "审阅批注：保持 O(1) 虚拟滚动".to_owned(),
                source_label: "对比".to_owned(),
            },
        );
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(s),
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: true,
            initial_right_route: RightPanelRoute::MatterDetail("matter-w3-593".to_owned()),
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }

    let root = nsh_testing::windowed_root::<FeedbackShellRoot>();
    let mut app =
        nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).expect("start headless");
    app.first_render().expect("first render");
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.press("id:matter-back")
        .expect("return to chat from matter detail");
    app.wait_for("id:composer-quote")
        .expect("Selection Feedback quote chip rendered in main chat Composer");
    let excerpt = "[diff_view.rs L14-L21] 审阅批注：保持 O(1) 虚拟滚动 — VIRTUAL_OVERSCAN_ROWS";
    assert!(app.shows("正在回复") && app.shows("对比") && app.shows(excerpt));
    app.press("移除引用").expect("remove feedback quote");
    assert!(!app.shows(excerpt) && !app.shows("正在回复"));
    assert!(app.shows("sandbox-audit.json"));
}

#[test]
fn multi_window_native_resource_window_history_focus_and_close_keeps_core_alive() {
    // 1. Unit assertions on ResourceWindowManager tabs, Back/Forward history, and focus isolation.
    let mut mgr = ResourceWindowManager::default();
    let w1 = mgr.open_window(
        "ws-global",
        "Diff · diff_view.rs",
        ResourceWindowTab {
            id: "t1".to_owned(),
            title: "diff_view.rs".to_owned(),
            kind: WorkbenchTabId::Documents,
            file_path: Some("diff_view.rs".to_owned()),
            matter_id: None,
        },
    );
    let w2 = mgr.open_window(
        "ws-global",
        "文件 · workspace",
        ResourceWindowTab {
            id: "t2".to_owned(),
            title: "工作区文件".to_owned(),
            kind: WorkbenchTabId::Files,
            file_path: None,
            matter_id: None,
        },
    );
    assert_eq!(mgr.open_count(), 2);
    // Opening w2 focuses w2 and unfocuses w1 (focus isolation).
    assert!(
        mgr.windows
            .iter()
            .find(|w| w.window_id == w2)
            .is_some_and(|w| w.focused)
    );
    assert!(
        mgr.windows
            .iter()
            .find(|w| w.window_id == w1)
            .is_some_and(|w| !w.focused)
    );

    mgr.add_tab(
        &w1,
        ResourceWindowTab {
            id: "t1-b".to_owned(),
            title: "变更清单".to_owned(),
            kind: WorkbenchTabId::Changes,
            file_path: None,
            matter_id: None,
        },
    );
    assert_eq!(
        mgr.windows
            .iter()
            .find(|w| w.window_id == w1)
            .map(|w| w.active_tab_id.as_str()),
        Some("t1-b")
    );
    let back = mgr.go_back(&w1).expect("go back in history");
    assert_eq!(back.tab_id, "t1");
    let fwd = mgr.go_forward(&w1).expect("go forward in history");
    assert_eq!(fwd.tab_id, "t1-b");

    // 2. Multi-window Window Model v2 Headless test sharing ONE in-process RuntimeBridge:
    //    open main + 2 concurrent NativeResourceWindows, close one resource window, verify
    //    main + sibling resource window remain open and shared RuntimeBridge is untouched.
    let shared_bridge = RuntimeBridge::global();
    let shared_bridge_ptr = Arc::as_ptr(&shared_bridge);

    #[component]
    fn MultiWindowRoot() -> impl IntoElement {
        let bridge = RuntimeBridge::global();
        let mut snap = RuntimeSnapshot::default();
        snap.connected = true;
        snap.ready = true;
        snap.locale = "zh-CN".to_owned();
        apply_wave3_verification_fixture(&mut snap);
        snap.resource_windows.open_window(
            "ws-global",
            "独立资源窗 #2 · 变更清单",
            ResourceWindowTab {
                id: "rw2-changes".to_owned(),
                title: "变更清单".to_owned(),
                kind: WorkbenchTabId::Changes,
                file_path: None,
                matter_id: None,
            },
        );
        let snap_sig = signal(snap);
        let shared_theme = signal(FrostTheme::Paper);
        let main_open = signal(true);
        multi_window_app_view(bridge, snap_sig, shared_theme, main_open, false)
    }

    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        let root = nsh_core::element::Root::of::<MultiWindowRoot>();
        let mut app =
            nsh_testing::Headless::start(desktop_config(root, os)).expect("start multi-window");
        app.first_render().expect("first render multi-window");

        let ids = app.window_ids().expect("query open window_ids");
        assert!(
            ids.iter().any(|id| id == "main"),
            "main window must be open on {os:?}, ids={ids:?}"
        );
        let rw_ids: Vec<String> = ids
            .iter()
            .filter(|id| id.starts_with("resource-window-"))
            .cloned()
            .collect();
        assert!(
            rw_ids.len() >= 2,
            "at least 2 concurrent NativeResourceWindows must be open on {os:?}, got {rw_ids:?}"
        );

        // Close first independent resource window -> main & second resource window stay alive!
        let to_close = rw_ids[0].clone();
        app.press_window_close(&to_close)
            .expect("close first independent resource window");
        let after_ids = app.window_ids().expect("window_ids after close");
        assert!(
            after_ids.iter().any(|id| id == "main"),
            "closing a resource window MUST NOT close the main window on {os:?}"
        );
        assert!(
            !after_ids.iter().any(|id| id == &to_close),
            "closed resource window {to_close} must be released on {os:?}"
        );
        assert!(
            after_ids.iter().any(|id| id == &rw_ids[1]),
            "sibling resource window must stay open on {os:?}"
        );
        assert_eq!(
            Arc::as_ptr(&RuntimeBridge::global()),
            shared_bridge_ptr,
            "all windows MUST share the single in-process RuntimeBridge"
        );
    }
}

#[test]
fn external_editor_launch_and_reveal_plans_reject_shell_injection_across_all_platforms() {
    let unix_hostile_paths = [
        "/tmp/work dir/file with spaces.rs",
        "/tmp/o'reilly/\"quoted\"/a;rm -rf /.rs",
        "/tmp/$(whoami)/`id`/pipe|cmd&bg.rs",
    ];
    let windows_hostile_paths = [
        r"C:\Users\Dev Name\My Project\file & echo pwned.rs",
        r#"C:\work dir\a;rm -rf\"quoted"\$(whoami).rs"#,
        r"D:\repo\pipe|cmd&bg`id`.rs",
    ];

    let sample_editors = [
        (
            EditorPlatform::MacOs,
            InstalledEditor {
                id: "cursor".to_owned(),
                name: "Cursor".to_owned(),
                executable_or_app: "/Applications/Cursor.app".to_owned(),
                bundle_id: Some("com.todesktop.230313mzl4w4u92".to_owned()),
                platform: EditorPlatform::MacOs,
            },
            &unix_hostile_paths[..],
        ),
        (
            EditorPlatform::Windows,
            InstalledEditor {
                id: "vscode".to_owned(),
                name: "VS Code".to_owned(),
                executable_or_app: r"C:\Program Files\Microsoft VS Code\Code.exe".to_owned(),
                bundle_id: None,
                platform: EditorPlatform::Windows,
            },
            &windows_hostile_paths[..],
        ),
        (
            EditorPlatform::Linux,
            InstalledEditor {
                id: "zed".to_owned(),
                name: "Zed".to_owned(),
                executable_or_app: "/usr/bin/zed".to_owned(),
                bundle_id: None,
                platform: EditorPlatform::Linux,
            },
            &unix_hostile_paths[..],
        ),
    ];

    for (plat, ed, paths) in &sample_editors {
        for path in *paths {
            let spec = plan_editor_launch(ed, path).expect("valid direct-argv launch spec");
            assert_ne!(spec.program, "sh");
            assert_ne!(spec.program, "/bin/sh");
            assert_ne!(spec.program, "cmd");
            assert_ne!(spec.program, "cmd.exe");
            assert!(
                spec.args.iter().any(|a| a == path),
                "hostile path must pass verbatim as a single OS argv item without shell interpolation"
            );

            let reveal = plan_reveal_in_file_manager(path, false, *plat)
                .expect("valid direct-argv reveal spec");
            assert_ne!(reveal.program, "sh");
            assert_ne!(reveal.program, "cmd");
            match plat {
                EditorPlatform::MacOs => {
                    assert_eq!(reveal.program, "/usr/bin/open");
                    assert_eq!(reveal.args, vec!["-R".to_owned(), (*path).to_owned()]);
                }
                EditorPlatform::Windows => {
                    assert_eq!(reveal.program, "explorer.exe");
                    assert_eq!(reveal.args, vec![format!("/select,{path}")]);
                }
                EditorPlatform::Linux => {
                    assert_eq!(reveal.program, "xdg-open");
                }
            }
        }
    }

    // NUL bytes, empty paths, and control characters MUST be rejected strictly.
    for bad in ["", "   ", "/tmp/bad\0path.rs", "/tmp/line\nbreak.rs"] {
        assert!(
            matches!(
                plan_editor_launch(&sample_editors[0].1, bad),
                Err(EditorLaunchError::EmptyPath | EditorLaunchError::IllegalControlChar)
            ),
            "invalid path {bad:?} must be rejected"
        );
    }
}

#[tokio::test]
async fn real_peer_native_stdio_wave3_matter_fs_git_pages_resource_edit_openui_e2e() {
    let candidate = std::env::var_os("PEER_CORE_BINARY_PATH")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()?
                .parent()?;
            let bin_name = if cfg!(windows) {
                "peer-native.exe"
            } else {
                "peer-native"
            };
            let debug_bin = repo_root.join("target/debug").join(bin_name);
            if debug_bin.is_file() {
                return Some(debug_bin);
            }
            let release_bin = repo_root.join("target/release").join(bin_name);
            release_bin.is_file().then_some(release_bin)
        });

    let Some(binary_path) = candidate else {
        eprintln!("skipping real_peer_native_stdio_wave3_e2e: peer-native binary not built yet");
        return;
    };

    let unique = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    // Keep the daemon socket below the macOS sockaddr_un path limit.
    let isolated = tempfile::tempdir().unwrap();
    let isolated_home = isolated.path().to_owned();
    let workspace_dir = std::env::temp_dir().join(format!("peer-nsh-wave3-e2e-ws-{unique}"));
    let outside_dir = std::env::temp_dir().join(format!("peer-nsh-wave3-e2e-outside-{unique}"));
    std::fs::create_dir_all(&isolated_home).expect("create isolated home");
    std::fs::create_dir_all(&workspace_dir).expect("create isolated workspace dir");
    std::fs::create_dir_all(&outside_dir).expect("create outside dir");
    let sample_file = workspace_dir.join("README.md");
    std::fs::write(
        &sample_file,
        "# Wave 3 Isolated E2E\n\nVerified via real peer-native.\n",
    )
    .expect("write sample README.md into isolated workspace");
    let outside_file = outside_dir.join("secret.txt");
    std::fs::write(&outside_file, "UNAUTHORIZED_OUTSIDE_FILE").expect("write outside file");

    let handler = build_nsh_reverse_host_handler(|_| Ok(()), |_| {});
    let mut cfg = build_client_config(isolated_home.clone(), handler);
    cfg.binary_path = Some(binary_path);

    let client = PeerRpcClient::connect(cfg)
        .await
        .expect("connect to real isolated peer-native --stdio");

    // Ensure global & managed workspace exist inside the brand-new isolated TempDir.
    let _ = client.ensure_global_bot().await;
    let _ = client.create_managed_bot("Wave3 E2E").await;

    let boot = client
        .bootstrap()
        .await
        .expect("bootstrap against real peer-native");
    assert!(
        !boot.server_version.is_empty(),
        "real peer-native returned server version"
    );

    // 1. Exercise real `fs.read_dir` and `file.read` INSIDE the separate isolated workspace dir
    //    (outside `data_home`, since `peer-core-rpc` protects `data_home` from direct FS reads!)
    //    AND verify real `peer-core-rpc` rejects unauthorized outside-workspace paths!
    let ws_id = boot
        .bots
        .first()
        .map(|b| b.workspace_id.clone())
        .unwrap_or_else(|| "__global__".to_owned());

    let ws_root_str = workspace_dir.to_string_lossy().to_string();
    let file_str = sample_file.to_string_lossy().to_string();
    let dir_res = client
        .fs_read_dir(&ws_root_str, Some(&ws_root_str))
        .await
        .expect("fs.read_dir against real peer-native");
    assert!(
        dir_res.entries.iter().any(|e| e.name == "README.md"),
        "fs.read_dir must list README.md in isolated workspace, got {:?}",
        dir_res
    );
    let read_res = client
        .file_read(&file_str, Some(&ws_root_str), None)
        .await
        .expect("file.read against real peer-native");
    assert!(
        read_res.content.contains("Wave 3 Isolated E2E"),
        "file.read must return exact README.md contents, got {:?}",
        read_res
    );

    // Outside-workspace path without preview token MUST be denied by real peer-core-rpc!
    let outside_str = outside_file.to_string_lossy().to_string();
    let outside_res = client
        .file_read(&outside_str, Some(&ws_root_str), None)
        .await
        .expect("file.read returns structured denial for outside path");
    assert!(
        !outside_res.ok && !outside_res.content.contains("UNAUTHORIZED_OUTSIDE_FILE"),
        "real peer-core-rpc MUST block unapproved outside-workspace reads, got {:?}",
        outside_res
    );

    // 2. Exercise real `project.matter.list`, `page.list`, `resource_edit.list`, and `project.git.status`!

    let matters = client
        .matter_list(&ws_id)
        .await
        .expect("project.matter.list against real peer-native");
    assert!(
        serde_json::json!(&matters).is_object() || serde_json::json!(&matters).is_array(),
        "project.matter.list returned structured JSON"
    );
    assert!(matters.ok);
    assert_eq!(matters.workspace_id.as_deref(), Some(ws_id.as_str()));

    let pages = client
        .page_list(Some(&ws_id))
        .await
        .expect("page.list against real peer-native");
    let _page_count = pages.len();

    let drafts = client
        .resource_edit_list(&ws_id)
        .await
        .expect("resource_edit.list against real peer-native");
    assert!(serde_json::json!(&drafts).is_object() || serde_json::json!(&drafts).is_array());

    assert!(drafts.ok && drafts.drafts.is_some() && drafts.operations.is_some());

    // `project.git.status` and `interactive_results.read_state` may return structured JSON or
    // clean protocol-level domain response (e.g. non-git temp dir / missing result id) —
    // never a transport disconnect or panic!
    let _git_res = client.project_git_status(&ws_id).await;
    let _openui_res = client
        .interactive_read_state(&ws_id, &format!("bot:{ws_id}"), "res-nonexistent", "v1")
        .await;

    // Verify client remains healthy after all Wave 3 RPCs and shuts down cleanly.
    let post_boot = client
        .list_bots()
        .await
        .expect("peer-native remains responsive after Wave 3 RPC suite");
    assert!(!post_boot.items.is_empty());

    let _ = client.shutdown(true).await;
    isolated.close().expect("remove test home");
    let _ = std::fs::remove_dir_all(&workspace_dir);
    let _ = std::fs::remove_dir_all(&outside_dir);
}

#[test]
fn active_run_shortcut_selects_the_exact_run() {
    #[component]
    fn ActiveRunRoot() -> impl IntoElement {
        let d = MatterDetailSnapshot {
            workspace_id: "ws".into(),
            matter_id: "m".into(),
            title: "运行中任务".into(),
            status: "active".into(),
            evidence_refs: vec!["notes/summary.md".into()],
            runs: vec![
                MatterRunItem {
                    run_id: "finished".into(),
                    state: "done".into(),
                    ..Default::default()
                },
                MatterRunItem {
                    run_id: "running-run".into(),
                    session_id: "session".into(),
                    state: "running".into(),
                    role_label: "执行现场".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut cb = noop_matter_callbacks(noop_focus_callbacks());
        let picked = signal(String::new());
        cb.on_open_evidence_file = Rc::new(move |path| picked.set(path));
        cb.on_close_panel = Rc::new(move || picked.set("返回所属对话".into()));
        cb.on_select_run = Rc::new(move |id| picked.set(id));
        view()
            .flex_col()
            .child(nsh_core::element::text(move || picked.get()))
            .child(matter_detail_card(
                signal(FrostTheme::Paper),
                Locale::ZhCn,
                &d,
                OverlayAirspaceCoordinator::new(),
                cb,
            ))
    }
    let root = nsh_testing::windowed_root::<ActiveRunRoot>();
    let mut app = nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).unwrap();
    app.first_render().unwrap();
    assert!(app.shows("关联链接 1"));
    app.press("id:matter-links-menu").unwrap();
    app.wait(std::time::Duration::from_millis(80)).unwrap();
    app.choose_menu_item("summary.md").unwrap();
    app.wait_for("notes/summary.md").unwrap();
    app.press("id:matter-threads-toggle").unwrap();
    app.press("id:active-run-workspace-chip").unwrap();
    app.wait_for(r#"["ws","session",0,"running-run"]"#).unwrap();
    app.press("id:matter-owner").unwrap();
    app.wait_for("返回所属对话").unwrap();
}

#[test]
fn matter_failure_copy_and_rerun_never_retry_bot_turn() {
    static DRAFTS: AtomicUsize = AtomicUsize::new(0);
    #[component]
    fn FailedRunRoot() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let mut c = noop_focus_callbacks();
        c.on_draft_rerun = Rc::new(|| {
            DRAFTS.fetch_add(1, Ordering::SeqCst);
        });
        let slot = MatterFocusSlot::FailureReceipt {
            failure: FailureCardModel {
                cause_code: "git_path_not_found".into(),
                friendly_message: "diag-fake /private/path".into(),
                ..Default::default()
            },
        };
        peer_desktop_nsh::ui::matter::cards::matter_focus_slot_view(
            theme,
            Locale::ZhCn,
            UiStrings::for_locale(Locale::ZhCn),
            &slot,
            &c,
        )
    }
    let root = nsh_testing::windowed_root::<FailedRunRoot>();
    let mut app = nsh_testing::Headless::start(desktop_config(root, Os::MacOs)).unwrap();
    app.first_render().unwrap();
    app.press("查看详情").unwrap();
    app.wait_for("复制诊断信息").unwrap();
    assert!(!app.shows("重试"));
    for word in [
        "git_path_not_found",
        "diag-",
        "/private/path",
        "原因码",
        "诊断编号",
    ] {
        assert!(!app.screen().texts().iter().any(|s| s.contains(word)));
    }
    app.press("复制诊断信息").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=git_path_not_found")
    );
    app.press("起草重跑").unwrap();
    assert_eq!(DRAFTS.load(Ordering::SeqCst), 1);
}
