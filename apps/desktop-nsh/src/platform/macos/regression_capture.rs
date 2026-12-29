//! Isolated offscreen scenes. Only the Prohibited capture host calls this module.
use super::*;
pub(super) fn shots(suite: &str) -> Option<Vec<ShotSpec>> {
    let (paper, dark) = match suite {
        "r177-history" => ("r177-history-paper-2x.png", "r177-history-obsidian-2x.png"),
        "r177-unknown" => ("r177-unknown-paper-2x.png", "r177-unknown-obsidian-2x.png"),
        "r46-paused-queue-after-stop" => (
            "r46-paused-queue-after-stop-paper-2x.png",
            "r46-paused-queue-after-stop-obsidian-2x.png",
        ),
        "r46-runtime-picker-zero-composer-shrink" => (
            "r46-runtime-picker-zero-composer-shrink-paper-2x.png",
            "r46-runtime-picker-zero-composer-shrink-obsidian-2x.png",
        ),
        "r46-single-processing-and-auto-drain" => (
            "r46-single-processing-and-auto-drain-paper-2x.png",
            "r46-single-processing-and-auto-drain-obsidian-2x.png",
        ),
        "r45h-single-processing-multi-step" => (
            "r45h-single-processing-multi-step-paper-2x.png",
            "r45h-single-processing-multi-step-obsidian-2x.png",
        ),
        "r45g-mainchat-queued-tray" => (
            "r45g-mainchat-queued-tray-paper-2x.png",
            "r45g-mainchat-queued-tray-obsidian-2x.png",
        ),
        "r45g-subworker-followup-and-queue" => (
            "r45g-subworker-followup-and-queue-paper-2x.png",
            "r45g-subworker-followup-and-queue-obsidian-2x.png",
        ),
        "r45e-first-run-onboarding" => (
            "r45e-first-run-onboarding-paper-2x.png",
            "r45e-first-run-onboarding-obsidian-2x.png",
        ),
        "r45-native-back-to-bottom" => (
            "r45-native-back-to-bottom-paper-2x.png",
            "r45-native-back-to-bottom-obsidian-2x.png",
        ),
        "r45-native-matter-wide-expanded" => (
            "r45-native-matter-wide-expanded-paper-2x.png",
            "r45-native-matter-wide-expanded-obsidian-2x.png",
        ),
        "r45-native-settled-decision-chronological" => (
            "r45-native-settled-decision-chronological-paper-2x.png",
            "r45-native-settled-decision-chronological-obsidian-2x.png",
        ),
        "r45-native-matter-threads-and-sidebar" => (
            "r45-native-matter-threads-and-sidebar-paper-2x.png",
            "r45-native-matter-threads-and-sidebar-obsidian-2x.png",
        ),
        "r45-native-main-decision-bar" => (
            "r45-native-main-decision-bar-paper-2x.png",
            "r45-native-main-decision-bar-obsidian-2x.png",
        ),
        "r45-native-task-workspace-siblings" => (
            "r45-native-task-workspace-siblings-paper-2x.png",
            "r45-native-task-workspace-siblings-obsidian-2x.png",
        ),
        "r45-native-settings-engines-borderless" => (
            "r45-native-settings-engines-borderless-paper-2x.png",
            "r45-native-settings-engines-borderless-obsidian-2x.png",
        ),
        "r45-native-settings-providers-error" => (
            "r45-native-settings-providers-error-paper-2x.png",
            "r45-native-settings-providers-error-obsidian-2x.png",
        ),
        "r45-native-settings-providers-loaded" => (
            "r45-native-settings-providers-loaded-paper-2x.png",
            "r45-native-settings-providers-loaded-obsidian-2x.png",
        ),
        "r45-native-settings-usage" => (
            "r45-native-settings-usage-paper-2x.png",
            "r45-native-settings-usage-obsidian-2x.png",
        ),
        "r45-native-settings-usage-bottom" => (
            "r45-native-settings-usage-bottom-paper-2x.png",
            "r45-native-settings-usage-bottom-obsidian-2x.png",
        ),
        "r44-native-main-decision-bar" => (
            "r44-native-main-decision-bar-paper-2x.png",
            "r44-native-main-decision-bar-obsidian-2x.png",
        ),
        "r44-native-scrubber-and-chat-scroll" => (
            "r44-native-scrubber-and-chat-scroll-paper-2x.png",
            "r44-native-scrubber-and-chat-scroll-obsidian-2x.png",
        ),
        "r44-native-matter-threads-and-sidebar" => (
            "r44-native-matter-threads-and-sidebar-paper-2x.png",
            "r44-native-matter-threads-and-sidebar-obsidian-2x.png",
        ),
        "r44-native-task-workspace-siblings" => (
            "r44-native-task-workspace-siblings-paper-2x.png",
            "r44-native-task-workspace-siblings-obsidian-2x.png",
        ),
        "work-panel-matter-groups" => (
            "work-panel-matter-groups-paper-2x.png",
            "work-panel-matter-groups-obsidian-2x.png",
        ),
        "r44-native-work-panel-interrupted" => (
            "r44-native-work-panel-interrupted-paper-2x.png",
            "r44-native-work-panel-interrupted-obsidian-2x.png",
        ),
        "r44-native-settings-engines-borderless" => (
            "r44-native-settings-engines-borderless-paper-2x.png",
            "r44-native-settings-engines-borderless-obsidian-2x.png",
        ),
        "r44-native-group-and-bot-drawer" => (
            "r44-native-group-and-bot-drawer-paper-2x.png",
            "r44-native-group-and-bot-drawer-obsidian-2x.png",
        ),
        "r44-native-bot-drawer" => (
            "r44-native-bot-drawer-paper-2x.png",
            "r44-native-bot-drawer-obsidian-2x.png",
        ),
        "r43-work-panel-single-status-and-interrupted" => (
            "r43-work-panel-single-status-and-interrupted-paper-2x.png",
            "r43-work-panel-single-status-and-interrupted-obsidian-2x.png",
        ),
        "r43-chat-scrollbar-inset-above-dock" => (
            "r43-chat-scrollbar-inset-above-dock-paper-2x.png",
            "r43-chat-scrollbar-inset-above-dock-obsidian-2x.png",
        ),
        "r42-needs-you-breaker-visible-all-surfaces" => (
            "r42-needs-you-breaker-visible-all-surfaces-paper-2x.png",
            "r42-needs-you-breaker-visible-all-surfaces-obsidian-2x.png",
        ),
        "r41-subagent-cancelled-dedup-and-short-sha" => (
            "r41-subagent-cancelled-dedup-and-short-sha-paper-2x.png",
            "r41-subagent-cancelled-dedup-and-short-sha-obsidian-2x.png",
        ),
        "r41-subagent-awaiting-outcome-parity" => (
            "r41-subagent-awaiting-outcome-parity-paper-2x.png",
            "r41-subagent-awaiting-outcome-parity-obsidian-2x.png",
        ),
        "r41-scrubber-lens-hover" => (
            "r41-scrubber-lens-hover-paper-2x.png",
            "r41-scrubber-lens-hover-obsidian-2x.png",
        ),
        "r41-scrubber-search-active" => (
            "r41-scrubber-search-active-paper-2x.png",
            "r41-scrubber-search-active-obsidian-2x.png",
        ),
        "r40-group-approval-card" => (
            "r40-group-approval-card-paper-2x.png",
            "r40-group-approval-card-obsidian-2x.png",
        ),
        "r40-bot-created-group-sidebar-and-link" => (
            "r40-bot-created-group-sidebar-and-link-paper-2x.png",
            "r40-bot-created-group-sidebar-and-link-obsidian-2x.png",
        ),
        "r40-bot-group-thread-attribution" => (
            "r40-bot-group-thread-attribution-paper-2x.png",
            "r40-bot-group-thread-attribution-obsidian-2x.png",
        ),

        "r39-settings-engines-plan-a-closed" => (
            "r39-settings-engines-plan-a-closed-paper-2x.png",
            "r39-settings-engines-plan-a-closed-obsidian-2x.png",
        ),
        "r39-settings-engines-plan-a-popover" => (
            "r39-settings-engines-plan-a-popover-paper-2x.png",
            "r39-settings-engines-plan-a-popover-obsidian-2x.png",
        ),
        "r39-regression-subagent-and-timeline" => (
            "r39-regression-subagent-and-timeline-paper-2x.png",
            "r39-regression-subagent-and-timeline-obsidian-2x.png",
        ),

        "r38-failure-card-human-clean" => (
            "r38-failure-card-human-clean-paper-2x.png",
            "r38-failure-card-human-clean-obsidian-2x.png",
        ),
        "r38-no-stale-failure-when-running" => (
            "r38-no-stale-failure-when-running-paper-2x.png",
            "r38-no-stale-failure-when-running-obsidian-2x.png",
        ),
        "r38-subagent-model-effort-local-time" => (
            "r38-subagent-model-effort-local-time-paper-2x.png",
            "r38-subagent-model-effort-local-time-obsidian-2x.png",
        ),

        "r37-cleanup-approval-trash-card" => (
            "r37-cleanup-approval-trash-card-paper-2x.png",
            "r37-cleanup-approval-trash-card-obsidian-2x.png",
        ),
        "r37-drawer-no-dup-and-remembered-dir" => (
            "r37-drawer-no-dup-and-remembered-dir-paper-2x.png",
            "r37-drawer-no-dup-and-remembered-dir-obsidian-2x.png",
        ),
        "r37-drawer-brain" => (
            "r37-drawer-brain-paper-2x.png",
            "r37-drawer-brain-obsidian-2x.png",
        ),
        "r37-privacy-skip-and-natural-settle" => (
            "r37-privacy-skip-and-natural-settle-paper-2x.png",
            "r37-privacy-skip-and-natural-settle-obsidian-2x.png",
        ),

        "r36-decision-settled-by-main-chat" => (
            "r36-decision-settled-by-main-chat-paper-2x.png",
            "r36-decision-settled-by-main-chat-obsidian-2x.png",
        ),
        "r37-subagent-equal-height-three-cards" => (
            "r37-subagent-equal-height-three-cards-paper-2x.png",
            "r37-subagent-equal-height-three-cards-obsidian-2x.png",
        ),
        "r36-subagent-running-trace-waterfall" => (
            "r36-subagent-running-trace-waterfall-paper-2x.png",
            "r36-subagent-running-trace-waterfall-obsidian-2x.png",
        ),
        "r36-subagent-done-orca-matter" => (
            "r36-subagent-done-orca-matter-paper-2x.png",
            "r36-subagent-done-orca-matter-obsidian-2x.png",
        ),
        "r36-subagent-drawer-closed" => (
            "r36-subagent-drawer-closed-paper-2x.png",
            "r36-subagent-drawer-closed-obsidian-2x.png",
        ),

        "r35-mid-chat-inline-decision-and-clean-right" => (
            "r35-mid-chat-inline-decision-and-clean-right-paper-2x.png",
            "r35-mid-chat-inline-decision-and-clean-right-obsidian-2x.png",
        ),
        "r35-decision-settled-both-sides-sync" => (
            "r35-decision-settled-both-sides-sync-paper-2x.png",
            "r35-decision-settled-both-sides-sync-obsidian-2x.png",
        ),
        "r35-right-timeline-scrolled-jump-btn" => (
            "r35-right-timeline-scrolled-jump-btn-paper-2x.png",
            "r35-right-timeline-scrolled-jump-btn-obsidian-2x.png",
        ),

        "r32-bot-drawer-roster-live" => (
            "r32-bot-drawer-roster-live-paper-2x.png",
            "r32-bot-drawer-roster-live-obsidian-2x.png",
        ),
        "r32-bot-drawer-roster-and-chat-receipt" => (
            "r32-bot-drawer-roster-and-chat-receipt-paper-2x.png",
            "r32-bot-drawer-roster-and-chat-receipt-obsidian-2x.png",
        ),
        "r32-bot-drawer-roster-edit-form" => (
            "r32-bot-drawer-roster-edit-form-paper-2x.png",
            "r32-bot-drawer-roster-edit-form-obsidian-2x.png",
        ),
        "r32-bot-drawer-roster-disabled-guard" => (
            "r32-bot-drawer-roster-disabled-guard-paper-2x.png",
            "r32-bot-drawer-roster-disabled-guard-obsidian-2x.png",
        ),
        "r32-settings-ai-three-items-and-defaults" => (
            "r32-settings-ai-three-items-and-defaults-paper-2x.png",
            "r32-settings-ai-three-items-and-defaults-obsidian-2x.png",
        ),
        "r32-usage-hourly-time-clean" => (
            "r32-usage-hourly-time-clean-paper-2x.png",
            "r32-usage-hourly-time-clean-obsidian-2x.png",
        ),

        "r30-engine-omp-onboarding" => (
            "r30-engine-omp-onboarding-paper-2x.png",
            "r30-engine-omp-onboarding-obsidian-2x.png",
        ),
        "r30-engine-pi-missing-companion" => (
            "r30-engine-pi-missing-companion-paper-2x.png",
            "r30-engine-pi-missing-companion-obsidian-2x.png",
        ),
        "r30-engine-opencode-discovered" => (
            "r30-engine-opencode-discovered-paper-2x.png",
            "r30-engine-opencode-discovered-obsidian-2x.png",
        ),
        "r30-engine-cursor-json-and-recovery" => (
            "r30-engine-cursor-json-and-recovery-paper-2x.png",
            "r30-engine-cursor-json-and-recovery-obsidian-2x.png",
        ),
        "r30-engine-cold-probing-progressive" => (
            "r30-engine-cold-probing-progressive-paper-2x.png",
            "r30-engine-cold-probing-progressive-obsidian-2x.png",
        ),
        "r30-matter-needsyou-borderless" => (
            "r30-matter-needsyou-borderless-paper-2x.png",
            "r30-matter-needsyou-borderless-obsidian-2x.png",
        ),
        "r29-engine-install-spinner" => (
            "r29-engine-install-spinner-paper-2x.png",
            "r29-engine-install-spinner-obsidian-2x.png",
        ),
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
        "r34-task-workspace-four-identities-live" => (
            "r34-task-workspace-four-identities-live-paper-2x.png",
            "r34-task-workspace-four-identities-live-obsidian-2x.png",
        ),
        "r34-task-workspace-parent-completed-delivery" => (
            "r34-task-workspace-parent-completed-delivery-paper-2x.png",
            "r34-task-workspace-parent-completed-delivery-obsidian-2x.png",
        ),
        "r34-task-workspace-completed-delivery" => (
            "r34-task-workspace-completed-delivery-paper-2x.png",
            "r34-task-workspace-completed-delivery-obsidian-2x.png",
        ),
        "r34-task-workspace-with-matter-drawer" => (
            "r34-task-workspace-with-matter-drawer-paper-2x.png",
            "r34-task-workspace-with-matter-drawer-obsidian-2x.png",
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
        "r32-tray" => ("r32-tray-paper-2x.png", "r32-tray-obsidian-2x.png"),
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
    let suite = scene(suite);
    let settings = suite.starts_with("r32-settings")
        || suite.starts_with("r32-usage")
        || suite.starts_with("r30-engine-")
        || suite.starts_with("r26-engine")
        || suite == "r27-engine-delete"
        || suite == "r28-engines-acp-connected-and-ready"
        || suite.starts_with("r26-remote")
        || suite.starts_with("r26-security")
        || suite == "tahoe-fast-mode-routing"
        || suite.starts_with("engines-")
        || matches!(
            suite,
            "r25-providers"
                | "r45-native-settings-providers-error"
                | "r45-native-settings-providers-loaded"
                | "r25-security"
                | "r25-usage"
                | "r25-omp"
                | "r29-engine-install-spinner"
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
            mode: if suite == "r45e-first-run-onboarding" {
                ShellViewMode::Onboarding
            } else if settings {
                ShellViewMode::SettingsCenter
            } else {
                ShellViewMode::Main
            },
            select_group: (matches!(
                suite,
                "r26-group-followup-stop"
                    | "r40-bot-group-thread-attribution"
                    | "r44-native-group-and-bot-drawer"
            ))
            .then_some("grp-v020-train"),
            select_bot_idx: Some(
                if matches!(
                    suite,
                    "pinned-single-selected"
                        | "r26-approval-and-gate"
                        | "r26-main-align"
                        | "r42-needs-you-breaker-visible-all-surfaces"
                        | "r43-work-panel-single-status-and-interrupted"
                        | "r43-chat-scrollbar-inset-above-dock"
                        | "r44-native-main-decision-bar"
                        | "r44-native-scrubber-and-chat-scroll"
                        | "r44-native-matter-threads-and-sidebar"
                        | "r44-native-work-panel-interrupted"
                        | "work-panel-matter-groups"
                        | "r45-native-back-to-bottom"
                        | "r45-native-matter-wide-expanded"
                        | "r45-native-settled-decision-chronological"
                        | "r45-native-matter-threads-and-sidebar"
                        | "r45-native-main-decision-bar"
                ) {
                    0
                } else {
                    1
                },
            ),
            popover: if matches!(suite, "r25-tray" | "r32-tray") {
                CapturePopoverMode::TrayPopover
            } else if matches!(
                suite,
                "tahoe-fast-mode-picker"
                    | "r28-composer-auto-model-acp"
                    | "r46-runtime-picker-zero-composer-shrink"
            ) {
                CapturePopoverMode::RuntimeCapsule
            } else {
                CapturePopoverMode::None
            },
            right_route: if (suite.starts_with("r35-")
                || matches!(
                    suite,
                    "r36-decision-settled-by-main-chat"
                        | "r37-privacy-skip-and-natural-settle"
                        | "r44-native-matter-threads-and-sidebar"
                        | "r45-native-matter-threads-and-sidebar"
                        | "r45-native-matter-wide-expanded"
                ))
                || suite.starts_with("r29-matter-")
                || matches!(
                    suite,
                    "r38-failure-card-human-clean" | "r38-no-stale-failure-when-running"
                )
                || suite == "r30-matter-needsyou-borderless"
                || suite == "r28-matter-detail-collab-wide"
            {
                Some(RightPanelRoute::MatterDetail("r28".into()))
            } else if suite.starts_with("r36-subagent-")
                || suite.starts_with("r41-subagent-")
                || suite == "r37-subagent-equal-height-three-cards"
                || suite == "r38-subagent-model-effort-local-time"
                || suite == "r44-native-task-workspace-siblings"
                || suite == "r45-native-task-workspace-siblings"
                || suite == "r45g-subworker-followup-and-queue"
                || matches!(
                    suite,
                    "r28-task-workspace-main-stage"
                        | "r28-narrow-task-workspace"
                        | "r34-task-workspace-four-identities-live"
                        | "r34-task-workspace-completed-delivery"
                        | "r34-task-workspace-with-matter-drawer"
                )
            {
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
            settings_section: settings.then_some(
                if matches!(
                    suite,
                    "r25-providers"
                        | "r45-native-settings-providers-error"
                        | "r45-native-settings-providers-loaded"
                ) {
                    SettingsSection::Providers
                } else if suite == "r26-remote-pairing-confirm" {
                    SettingsSection::Remote
                } else if matches!(suite, "r25-security" | "r26-security-and-main-regression") {
                    SettingsSection::Rules
                } else if suite == "r25-usage"
                    || suite.starts_with("r32-usage")
                    || suite == "r45-native-settings-usage"
                    || suite == "r45-native-settings-usage-bottom"
                {
                    SettingsSection::Usage
                } else if suite == "r23-appearance" {
                    SettingsSection::Appearance
                } else {
                    SettingsSection::Runtimes
                },
            ),
            bot_drawer_open: suite.starts_with("r37-drawer-")
                || suite == "tahoe-motion-surfaces"
                || suite.starts_with("r32-bot")
                || suite == "r44-native-bot-drawer",
        })
        .collect(),
    )
}
fn scene(suite: &str) -> &str {
    match suite {
        "r39-regression-subagent-and-timeline" => "r38-subagent-model-effort-local-time",
        "r39-settings-engines-plan-a-closed" | "r39-settings-engines-plan-a-popover" => {
            "r30-engine-opencode-discovered"
        }
        "r44-native-main-decision-bar" => "r42-needs-you-breaker-visible-all-surfaces",
        "r44-native-scrubber-and-chat-scroll" => "r41-scrubber-search-active",
        "r44-native-work-panel-interrupted" => "r43-work-panel-single-status-and-interrupted",
        "r44-native-settings-engines-borderless" => "r30-engine-opencode-discovered",
        "r45-native-back-to-bottom" => "r41-scrubber-search-active",
        "r45-native-main-decision-bar" => "r42-needs-you-breaker-visible-all-surfaces",
        "r45-native-matter-threads-and-sidebar" => "r44-native-matter-threads-and-sidebar",
        "r45-native-task-workspace-siblings" => "r44-native-task-workspace-siblings",
        "r45-native-settings-engines-borderless" => "r30-engine-opencode-discovered",
        "r45-native-settings-usage" => "r25-usage",
        "r45-native-settings-usage-bottom" => "r25-usage",
        "r44-native-group-and-bot-drawer" => "r40-bot-group-thread-attribution",
        "r44-native-bot-drawer" => "r37-drawer-brain",
        other => other,
    }
}
pub(super) fn prepare(s: &mut crate::state::RuntimeSnapshot, dir: &Path, suite: &str) {
    let suite = scene(suite);
    if matches!(suite, "r177-history" | "r177-unknown") {
        prepare_r177(s, dir, suite == "r177-unknown");
        return;
    }
    if suite == "r46-paused-queue-after-stop" {
        prepare_r46_paused_queue_after_stop(s, dir);
        return;
    }
    if suite == "r46-runtime-picker-zero-composer-shrink" {
        prepare_r46_runtime_picker_zero_composer_shrink(s, dir);
        return;
    }
    if suite == "r46-single-processing-and-auto-drain" {
        prepare_r46_single_processing_and_auto_drain(s, dir);
        return;
    }
    if suite == "r45h-single-processing-multi-step" {
        prepare_r45h_single_processing_multi_step(s, dir);
        return;
    }
    if suite == "r45g-mainchat-queued-tray" {
        prepare_r45g_mainchat_queued_tray(s, dir);
        return;
    }
    if suite == "r45g-subworker-followup-and-queue" {
        prepare_r45g_subworker_followup_and_queue(s, dir);
        return;
    }
    if suite == "r45e-first-run-onboarding" {
        prepare_r45e_first_run_onboarding(s);
        return;
    }
    if suite == "r45-native-matter-wide-expanded" {
        prepare_r45_matter_wide_expanded(s, dir);
        return;
    }
    if suite == "r45-native-settled-decision-chronological" {
        prepare_r45_settled_decision_chronological(s, dir);
        return;
    }
    if suite == "r44-native-matter-threads-and-sidebar" {
        prepare_r44_matter_threads_and_sidebar(s, dir);
        return;
    }
    if suite == "r44-native-task-workspace-siblings" {
        prepare_r44_task_workspace_siblings(s, dir);
        return;
    }
    if suite == "work-panel-matter-groups" {
        use crate::rpc::{
            LocalizedText, MatterPresentationPhase, MatterPresentationV1, MatterProjectionItem,
        };
        prepare_r43_work_panel_single_status(s);
        if let Some(proj) = s.projections.get_mut(&s.bots[0].workspace_id) {
            proj.items.push(MatterProjectionItem {
                matter_id: "m-76".into(),
                number: Some(76),
                title: "检查消息顺序与恢复流程".into(),
                presentation: Some(MatterPresentationV1 {
                    phase: MatterPresentationPhase::Queued,
                    badge_label: LocalizedText::new("未启动", "Not started"),
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
        return;
    }
    if suite == "r43-work-panel-single-status-and-interrupted" {
        prepare_r43_work_panel_single_status(s);
        return;
    }
    if suite == "r43-chat-scrollbar-inset-above-dock" {
        prepare_r43_scrollbar_inset(s);
        return;
    }
    if suite == "r42-needs-you-breaker-visible-all-surfaces" {
        prepare_r42_needs_you(s);
        return;
    }
    if suite.starts_with("r41-scrubber-") {
        prepare_r41_scrubber(s);
        return;
    }
    if suite.starts_with("r41-subagent-") {
        prepare_r41_subagent(s, suite);
        return;
    }
    if suite.starts_with("r40-") {
        prepare_groups(s, dir, suite);
        return;
    }
    if suite.starts_with("r37-drawer-") {
        prepare_roster(s, dir, suite);
        let ws = s.bots[1].workspace_id.clone();
        s.remembered_directories.insert(
            ws.clone(),
            vec![crate::rpc::VaultApprovalRuleItem {
                rule_id: "fixture".into(),
                workspace_id: Some(ws),
                scope_label: "/Users/demo/Documents/设计稿".into(),
                revision: 1,
                ..Default::default()
            }],
        );
        return;
    }
    if suite == "r37-cleanup-approval-trash-card" {
        use serde_json::json;
        composer_capture::prepare_actions(s, dir);
        let bot = &mut s.bots[1];
        bot.name = Some("磁盘清理大师".into());
        bot.profile.display_name = "磁盘清理大师".into();
        bot.preview = "请确认要清理的缓存".into();
        let c = s.conversations.get_mut(&bot.workspace_id).unwrap();
        c.messages=crate::rpc::decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[
           {"id":"ask","kind":"user_input","createdAt":"2026-12-22T15:06:00Z","content":"帮我找出可以回收的旧开发缓存。"},
           {"id":"answer","kind":"agent_reply","createdAt":"2026-12-22T15:11:00Z","content":"找到三处旧缓存，共约 4.8 GB。请核对下面的清单。"}
        ]})).unwrap()).messages.into();
        c.draft_quote = None;
        c.draft_attachments.clear();
        c.live_turn = None;
        c.pending=std::sync::Arc::new(vec![crate::state::approvals::Pending{
            id:"capture-trash".into(),session:String::new(),created_at:String::new(),title:"移入废纸篓".into(),policy:json!(1),actions:vec!["allow_once".into(),"deny".into()],obligation:false,upload:false,
            review:json!({"fileReview":{"version":1,"method":"trash","digest":"capture","totalBytes":4800000000_u64,"items":[
                {"path":"/Users/demo/Library/Caches/Build/archive.zip","bytes":2400000000_u64},
                {"path":"/Users/demo/Library/Caches/Preview/index.bin","bytes":1600000000},
                {"path":"/Users/demo/Library/Caches/Render/model.bin","bytes":800000000}
            ]}}).to_string(),
            ..Default::default()
        }]);
        return;
    }
    if suite.starts_with("r32-bot") {
        prepare_roster(s, dir, suite);
        return;
    }
    if suite.starts_with("r32-settings") {
        prepare_r28(s, dir, "r28-engines-acp-connected-and-ready");
        return;
    }
    let suite = if suite.starts_with("r32-usage") {
        "r25-usage"
    } else {
        suite
    };

    if suite.starts_with("r30-engine-") {
        crate::state_wave4::onboarding::prepare(s, suite);
        return;
    }
    let suite = if suite == "r30-matter-needsyou-borderless" {
        "r29-matter-narrow-needsyou"
    } else {
        suite
    };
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
        crate::state::merge_bot_activity(s,crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"live","conversationId":"","replyText":"","replyTo":["next"],"runtime":{"kind":"acp","acpProductId":"antigravity_acp"},"phase":"thinking","revision":1}})).unwrap());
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
        d.activities = crate::rpc::decode_matter_events(serde_json::from_value(json!({"ok":true,"events":[
         {"seq":3,"kind":"worktree_created","body":"已挂载工作树 fix/pose-leg-recovery","createdAt":"2026-12-22T07:19:00Z"},
         {"seq":4,"kind":"progress","authorRole":"bot","createdAt":"2026-12-22T07:21:00Z","body":"根因已确认。后处理把左右脚成对可见写成了硬性条件，当右脚出框导致单侧脚踝置信度跌破 0.35 时，整组 6 个关键点都会被清空。已在隔离工作树拆分左右腿独立追踪，保留可见的膝盖与小腿骨架。正在渲染同帧对比，接下来会逐帧核对遮挡和恢复时的表现。"}]})).unwrap());
        if suite.ends_with("needsyou") {
            d.decision_source = serde_json::from_value(json!({"gateId":"pick","createdAt":"2026-12-22T07:25:00Z","questions":[
        {"questionId":"a","prompt":"单侧脚踝出框时，采用哪种呈现策略？","allowFreeText":false,"options":[{"id":"1","label":"保留可见膝盖和小腿，仅隐藏出框脚踝","recommended":true},{"id":"2","label":"用低透明度虚线外推估计位置"}]},
        {"questionId":"b","prompt":"对比报告生成后，是否合入主工作区？","allowFreeText":false,"options":[{"id":"3","label":"先查看对比报告再决定","recommended":true},{"id":"4","label":"回归通过后合入"}]}]})).unwrap();
            d.open_gate = crate::rpc::matter::decode_gate(&d.decision_source, &d.matter_id);
        }
        return;
    }
    if suite.starts_with("r38-")
        || suite.starts_with("r36-subagent-")
        || suite == "r37-subagent-equal-height-three-cards"
    {
        let done = suite.ends_with("done-orca-matter");
        prepare_r28(
            s,
            dir,
            if done {
                "r34-task-workspace-completed-delivery"
            } else {
                "r34-task-workspace-four-identities-live"
            },
        );
        if let Some(d) = s.matter_details.get_mut("r28") {
            d.done_means = vec!["列出超过 1 GB 的开发缓存，标明占用情况，不删除文件。".into()];
            d.runs[0].role_label = "复查余量与只读权限".into();
            let mut earlier = d.runs[0].clone();
            earlier.session_id = "initial-inventory".into();
            earlier.run_id = "initial".into();
            earlier.role_label = "初轮磁盘盘点".into();
            earlier.state = "completed".into();
            earlier.summary = "已核对本地卷容量与临时构建目录。".into();
            d.run_times.insert(
                earlier.run_id.clone(),
                ("2026-12-22T15:01:00Z".into(), "2026-12-22T15:05:00Z".into()),
            );
            d.run_times.insert(
                d.runs[0].run_id.clone(),
                (
                    "2026-12-22T15:08:00Z".into(),
                    if done {
                        "2026-12-22T15:11:00Z".into()
                    } else {
                        String::new()
                    },
                ),
            );
            d.activities = crate::rpc::decode_matter_events(
                serde_json::from_value(json!({"ok":true,"events":[{"seq":1,"kind":"matter_created","authorRole":"bot","body":"创建了此任务","createdAt":"2026-12-22T15:00:00Z"}]})).unwrap(),
            );
            if suite.starts_with("r38-") {
                let ws = s.bots[1].workspace_id.clone();
                let mut rows = vec![
                    json!({"id":"ask","role":"user","content":"帮我核对开发缓存和临时目录的占用，先不要删除文件。"}),
                ];
                if suite == "r38-failure-card-human-clean" {
                    rows.push(json!({"id":"timeout","kind":"system_card","card":"agent_unavailable","role":"assistant","turnId":"turn-inventory","replyTo":["ask"],"meta":{"diagnostic":{"causeCode":"model_timeout","retryable":true}},"cards":[{"actions":[{"id":"retry","payload":{"turnId":"turn-inventory"}}]}]}));
                } else {
                    rows.push(json!({"kind":"agent_reply","id":"active","content":"上次检查时有一个临时目录已被清理。我会继续核对其余目录，单独列出未覆盖的位置。"}));
                }
                s.conversations.get_mut(&ws).unwrap().messages =
                    crate::rpc::decode_read_conversation(
                        serde_json::from_value(json!({"ok":true,"messages":rows})).unwrap(),
                    )
                    .messages
                    .into();
                d.activities.extend(crate::rpc::decode_matter_events(serde_json::from_value(json!({"ok":true,"events":[
                    {"seq":2,"kind":"run_started","authorRole":"host","body":"开始执行","artifactPath":"runs/r28-0/spec.md","payload":{"runId":"r28-0","sessionId":"r28-run","executionContract":{},"contractDigest":"fixture"},"createdAt":"2026-12-22T15:08:00Z"},
                    {"seq":3,"kind":"status_changed","actorKind":"host","payload":{"runId":"r28-0","previousState":"queued","previousHostStatus":"queued","from":"queued","to":"running","hostStatus":"running","state":"running"},"createdAt":"2026-12-22T15:08:01Z"}
                ]})).unwrap()));
                d.runs[0].effort = Some("high".into());
                earlier.state = "failed".into();
                earlier.failure_code = Some("git_path_not_found".into());
                earlier.summary.clear();
                if suite == "r38-failure-card-human-clean" {
                    d.runs[0].state = "failed".into();
                    d.runs[0].failure_code = Some("git_path_not_found".into());
                    d.status = "waiting".into();
                    d.failure_card = Some(crate::rpc::FailureCardModel {
                        cause_code: "git_path_not_found".into(),
                        ..Default::default()
                    });
                    return;
                }
            }
            d.runs.push(earlier);
        }
        return;
    }
    if suite.starts_with("r35-")
        || matches!(
            suite,
            "r36-decision-settled-by-main-chat" | "r37-privacy-skip-and-natural-settle"
        )
    {
        prepare_r28(s, dir, suite);
        prepare_decision(s, suite);
        return;
    }
    if suite.starts_with("r28-") || suite.starts_with("r34-task-workspace-") {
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
                | "r45-native-settings-providers-error"
                | "r45-native-settings-providers-loaded"
                | "r25-security"
                | "r25-usage"
                | "r25-omp"
                | "r29-engine-install-spinner"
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
        if suite == "r29-engine-install-spinner" {
            s.installation = Some(crate::state_wave4::Installation::Running(
                "omp".into(),
                None,
                None,
            ));
            s.install_log.phase = "installing_package".into();
            s.install_log.lines = ["正在安装 OMP".into()].into();
        }
        if matches!(
            suite,
            "r25-providers" | "r45-native-settings-providers-loaded"
        ) {
            s.providers.swap(0, 1);
            s.providers[0].budget_currency = "USD".into();
            s.providers[0].monthly_budget_limit = Some("60.00".into());
        }
        if suite == "r45-native-settings-providers-error" {
            s.providers.clear();
            s.settings_domain_errors.insert(
                "providers".into(),
                "模型提供商未能加载（Peer Core protocol error: failed decoding 'classic.llm.providers.groups' response: invalid type: null, expected a string at line 1 column 284）".into(),
            );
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
    if suite == "r32-tray" {
        composer_capture::prepare_actions(s, dir);
        s.bots.truncate(3);
        for (bot, preview) in s.bots.iter_mut().zip([
            "**所有测试照常执行**，已完成回归检查。",
            "Agent unavailable",
            "已整理本周的工作摘要。",
        ]) {
            bot.active_sessions.clear();
            bot.state.running = 0;
            bot.state.needs_you = 0;
            bot.state.agent_status = None;
            bot.preview = preview.into();
            bot.last_preview_card = None;
        }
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
        c.read = crate::state::reads::Window::ready();
        c.live_turn = None;
        c.has_older = false;
        let projection = s.projections.entry(ws.clone()).or_default();
        projection.wire.archived_total = Some(65);
        projection.wire.logical_conversation_id = logical.clone();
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
            s.projections.get_mut(&ws).unwrap().wire.attempts = vec![serde_json::from_value(json!({"attemptId":"sample","inputId":"image","state":"failed","version":1,"retryable":false,"actionIds":[],"failure":{"subject":{"kind":"attempt","attemptId":"sample"},"failureStage":"frozen","causeCode":"MODEL_MISMATCH","helperLookupSource":"none","helperExists":null,"helperExitKind":null,"retryable":false,"diagnosticId":"diag-1","userSafeMessage":"模型与绑定不匹配"}})).unwrap()];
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
            let p=s.projections.entry(ws.clone()).or_default();p.wire.logical_conversation_id=logical;
            p.wire.attempts=vec![serde_json::from_value(json!({"inputId":"input","attemptId":"turn","state":"running","version":3,"retryable":false,"actionIds":[]})).unwrap()];c.live_turn=None;
        }
        "effect-unknown-banner"=>{
            rows.push(json!({"id":"u2","inputId":"input","role":"user","content":"核对打包记录，完成后再更新说明。","createdAt":"2026-12-21T07:36:00Z"}));
            let p=s.projections.entry(ws.clone()).or_default();
            p.wire.logical_conversation_id=logical;
            p.wire.attempts=vec![serde_json::from_value(json!({"inputId":"input","state":"effect_unknown","attemptId":"turn","createdAtMs":1797838560000u64,"version":4,"retryable":false,"actionIds":["reconcile","confirm_skip_unknown"],"failure":{"subject":{"kind":"attempt","attemptId":"turn"},"failureStage":"codex_turn","causeCode":"STREAM_DISCONNECTED","helperLookupSource":"none","helperExists":null,"helperExitKind":null,"durationMs":98311,"retryable":false,"diagnosticId":"diag-1","userSafeMessage":"连接意外断开"}})).unwrap()];
            p.wire.actions=["reconcile","confirm_skip_unknown"].map(|kind|serde_json::from_value(json!({"actionId":kind,"kind":kind,"subject":{"attemptId":"turn"},"enabled":true,"version":4,"display":{"zh":"","en":""},"target":"","priority":0})).unwrap()).to_vec();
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
            let p=s.projections.entry(ws.clone()).or_default();p.wire.archived_total=Some(65);p.items.clear();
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
            p.wire.archived_total=Some(65);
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
    c.messages = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({"ok":true,"messages":rows})).unwrap(),
    )
    .messages
    .into();
    if suite == "r25-timeline" {
        let origin = chrono::Utc::now().timestamp_millis() - 589300;
        c.messages[0].timestamp_label = "10:48".into();
        c.messages[1].timestamp_label = "10:57".into();
        let a=crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"a1","conversationId":"","phase":"responding","revision":1,"startedAtMs":origin,
      "modelSpans":[{"startedAtMs":origin,"endedAtMs":origin+11500,"durationMs":11500}],
      "segments":[{"id":"s1","name":"read_file","startedAtMs":origin+11500,"durationMs":800,"status":"succeeded"},
      {"id":"s2","name":"search_files","startedAtMs":origin+12300,"durationMs":800,"status":"succeeded"},
      {"id":"s3","name":"read_file","startedAtMs":origin+13100,"durationMs":800,"status":"succeeded"},
      {"id":"s4","name":"run_command","startedAtMs":origin+13900,"status":"running"}],
      "replyTo":["u1"],"replyText":"安装包和命令行工具的版本一致。我正在核对签名和文件完整性，稍后会把检查结果列在这里。"}})).unwrap();
        crate::state::merge_bot_activity(s, a);
        let rows = &mut s.conversations.get_mut(&ws).unwrap().messages;
        assert_eq!(rows[1].id, "live:a1");
        rows[1].timestamp_label = "10:49".into();
    } else if matches!(suite, "r23-chat" | "r23-process") {
        let mut a=crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"current","conversationId":"","phase":"responding","revision":5,"elapsedMs":10300,"modelSpans":[{"startedAtMs":1700000000000i64,"endedAtMs":1700000002500i64,"durationMs":2500},{"startedAtMs":1700000004500i64,"endedAtMs":1700000005600i64,"durationMs":1100}],"replyTo":["next"],"replyText":"正在核对正文与代码块的对比度。","runtimeContextUsage":{"used":97580,"size":1048576}}})).unwrap();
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
            &json!({"workspaceId":ws,"status":"active","activity":{"turnId":"active","conversationId":"","phase":"responding","revision":1,"replyText":"","replyTo":["input-1"],"runtimeContextUsage":{"used":18000,"size":258400}}})
        ).unwrap());
    } else if suite == "composer-live-telemetry" {
        crate::state::merge_bot_activity(s,crate::rpc::BotActivityNotification::from_params(&json!({"workspaceId":ws,"status":"active","activity":{"turnId":"fresh","conversationId":"","phase":"responding","revision":3,"elapsedMs":10000,"replyText":"正在核对下一组更新。","replyTo":[],"runtimeContextUsage":{"used":97580,"size":1048576},"usage":{"inputTokens":32000,"cacheReadTokens":68000,"outputTokens":482}}})).unwrap());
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
            dir.configured.push(serde_json::from_value(serde_json::json!({"instanceId":e.instance_id,"manifestId":"claude_code","binaryPath":e.binary_path,"authMode":"byos","enabled":true})).unwrap());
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
                    created_at: String::new(),
                    id: "example".into(),
                    session: String::new(),
                    title: "工具审批 · 写入文件".into(),
                    review: "在当前项目创建 release-notes.md".into(),
                    policy: serde_json::json!(1),
                    actions: vec!["allow_once".into(), "allow_always".into(), "deny".into()],
                    obligation: false,
                    upload: false,
                    ..Default::default()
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
            d.configured.push(serde_json::from_value(json!({"instanceId":id,"manifestId":id,"enabled":true,"authMode":"byos","binaryPath":e.binary_path})).unwrap());
            d.entries.insert(0, e);
        }
        return;
    }
    composer_capture::prepare_actions(s, dir);
    let ws = s.bots[1].workspace_id.clone();
    if suite == "r34-task-workspace-parent-completed-delivery" {
        use crate::rpc::{
            LocalizedText, MatterPresentationPhase as Phase, MatterPresentationTone as Tone,
            MatterPresentationV1, MatterProjectionItem,
        };
        let bot = &mut s.bots[1];
        bot.active_sessions.clear();
        bot.preview = "已收到盘点报告，正在核查两项临时目录。".into();
        let projection = s.projections.get_mut(&ws).unwrap();
        projection.wire.actions.clear();
        projection.wire.rail.clear();
        projection.wire.archived_total = Some(1);
        projection.items = [
            (
                6,
                "核查两项临时目录的用途",
                Phase::Running,
                Tone::Active,
                "进行中",
                "Running",
            ),
            (
                5,
                "盘点本机开发缓存与临时目录",
                Phase::Done,
                Tone::Good,
                "已完成",
                "Completed",
            ),
        ]
        .into_iter()
        .map(|(n, title, phase, tone, zh, en)| MatterProjectionItem {
            matter_id: format!("m-{n}"),
            number: Some(n),
            title: title.into(),
            display: Some(LocalizedText {
                zh: format!("#{n} {title}"),
                en: format!("#{n} {title}"),
            }),
            archived: n == 5,
            presentation: Some(MatterPresentationV1 {
                phase,
                tone,
                badge_label: LocalizedText {
                    zh: zh.into(),
                    en: en.into(),
                },
                detail_line: None,
                duration_ms: (n == 5).then_some(12600),
            }),
            ..Default::default()
        })
        .collect();
        let c = s.conversations.get_mut(&ws).unwrap();
        c.messages=crate::rpc::decode_read_conversation(
            serde_json::from_value(json!({"ok":true,"messages":[
                {"id":"goal","kind":"user_input","createdAt":"2026-12-25T00:00:00Z","content":"请先盘点开发缓存和临时目录，整理一份清理建议。先不要删除文件。"},
                {"id":"dispatch","kind":"agent_reply","createdAt":"2026-12-25T00:00:03Z","content":"我已把只读盘点交给子任务 #5，等报告返回后会核对哪些目录仍在使用。"},
                {"id":"wake","kind":"agent_reply","createdAt":"2026-12-25T00:00:19Z","content":"已收到 #5 的盘点报告。我复核了仍在使用的目录，已将它们从清理建议中排除。\n\n可以优先查看已归档版本的构建缓存。临时目录中还有两项用途不明，我已派发 #6 做只读核查。所有文件均已保留。"}
            ]})).unwrap()
        ).messages.into();
        return;
    }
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
    let mut r = MatterRunItem {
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
    if suite.starts_with("r34-task-workspace-") {
        r.is_read_only = true;
        r.steps = vec![Default::default(); 2];
        r.elapsed_label = Some("12.6s".into());
        r.model = Some("gpt-6.3-astra".into());
        r.executor_kind = "peer".into();
        r.manifest_id = None;
        r.worktree_path = None;
        r.summary = "核对开发缓存与构建目录，不执行清理。".into();
        if suite.ends_with("completed-delivery") {
            r.state = "completed".into()
        }
    }
    let events = crate::rpc::matter::decode_matter_events(serde_json::from_value(json!({"ok":true,"events":[
    {"seq":1,"kind":"question","body":"发布说明需要覆盖哪些平台？","authorRole":"worker","blocking":true},
    {"seq":2,"kind":"reply","body":"请覆盖 macOS、Windows 和 Linux。","authorRole":"bot"},
    {"seq":3,"kind":"needs_you","body":"是否保留旧版本升级步骤？","authorRole":"bot"},
    {"seq":4,"kind":"decision_answered","body":"保留，并单列注意事项。","authorRole":"user"},
    {"seq":5,"kind":"submission","body":"第一轮检查已提交。","authorRole":"worker","artifactPath":"report.md"},
    {"seq":6,"kind":"revision_request","body":"补充第二轮核对","authorRole":"bot","payload":{"mustFix":["补充离线安装步骤"],"evidenceRefs":["README.md"]}}
    ]})).unwrap());
    s.matter_details.insert(
        "r28".into(),
        MatterDetailSnapshot {
            workspace_id: ws,
            matter_id: "r28".into(),
            number: 5,
            title: if suite.starts_with("r34-") {
                "盘点本机开发缓存与临时目录"
            } else {
                "核对发布说明与安装步骤"
            }
            .into(),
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
    if suite.starts_with("r34-task-workspace-")
        && let Some(detail) = s.matter_details.get_mut("r28")
    {
        detail.goal = "只读核对开发缓存和临时构建目录的磁盘占用。".into();
        detail.spec_markdown="排除运行中的 r31。逐项记录目录大小和最后修改时间，占用情况无法确认时标明未知。不得删除文件。".into();
        detail.activities.clear();
        detail.worktree_facts = None;
        if suite.ends_with("completed-delivery") {
            detail.status = "completed".into()
        }
    }
}

fn prepare_roster(s: &mut crate::state::RuntimeSnapshot, dir: &Path, suite: &str) {
    use serde_json::json;
    composer_capture::prepare_actions(s, dir);
    s.runtime_catalog
        .engines
        .push(crate::rpc::RuntimeEngineOption {
            id: "local:claude".into(),
            instance_id: Some("local:claude".into()),
            kind: "claude_code".into(),
            display_name: "Claude Code".into(),
            ..Default::default()
        });
    let disabled = suite.ends_with("disabled-guard");
    let name = if disabled {
        "技术总监"
    } else {
        "美术总监"
    };
    let bot = &mut s.bots[1];
    bot.profile.display_name = name.into();
    bot.name = Some(name.into());
    bot.preview = "子 Agent 点名册".into();
    bot.state = Default::default();
    let ws = bot.workspace_id.clone();
    let conv = bot.effective_conversation_id();
    let main = json!({"name":"角色建模","id":"modeling_3d","description":"角色、道具和场景需要高精度建模时派给我。","runtimeInstanceId":"local:codex","modelId":"gpt-6.3-astra","reasoningEffort":"high","state":"ready","available":true});
    let other = json!({"name":"材质设计","id":"material","description":"制作材质贴图，检查色彩与灯光表现。","runtimeInstanceId":"local:claude","modelId":"claude-sonnet-4-6","state":"login_required","available":false});
    let items = if disabled {
        json!([{"name":"代码审查","id":"review","description":"检查改动与测试覆盖，列出需要修复的问题。","runtimeInstanceId":"local:codex","modelId":"gpt-6.3-astra","state":"ready","available":true}])
    } else {
        json!([main, other])
    };
    let state = s.subagent_rosters.entry(ws.clone()).or_default();
    state.data = json!({"workspaceId":ws,"registrationId":"fixture","revision":2,"allowChatRosterEdit":!disabled,"items":items});
    let thread = s.conversations.get_mut(&ws).unwrap();
    thread.logical_conversation_id = conv;
    thread.draft_quote = None;
    thread.draft_attachments.clear();
    thread.live_turn = None;
    let question = if disabled {
        "把代码审查从点名册里移除。"
    } else {
        "在我的点名册里添加角色建模，复杂的角色和场景交给它，思考力度选高。"
    };
    let answer = if disabled {
        "此 Bot 已关闭对话修改点名册。请在「机器人设置」的「大脑」中开启后再试。"
    } else {
        "已添加角色建模。以后遇到高精度建模任务，我会优先匹配这个档位。"
    };
    thread.messages.replace(vec![
        crate::rpc::ConversationMessage {
            id: "roster-user".into(),
            role: crate::rpc::ConversationRole::User,
            input_id: Some("input-1".into()),
            content: question.into(),
            ..Default::default()
        },
        crate::rpc::ConversationMessage {
            id: "roster-reply".into(),
            role: crate::rpc::ConversationRole::Assistant,
            content: answer.into(),
            ..Default::default()
        },
    ]);
    if !disabled {
        state.committed(&json!({"ok":true,"changed":true,"replayed":false,"registrationId":"fixture","workspaceId":ws,"rosterRevision":2,"profileId":"modeling_3d","action":"add","operationId":"fixture-add","item":main,"inputId":"input-1"}));
    }
}

fn prepare_decision(s: &mut crate::state::RuntimeSnapshot, suite: &str) {
    use crate::rpc::*;
    use serde_json::json;
    let settled = suite.contains("settled");
    let bot = &mut s.bots[1];
    bot.name = Some("磁盘清理大师".into());
    bot.profile.display_name = "磁盘清理大师".into();
    bot.preview = if settled {
        "已收到决定，继续补测磁盘余量。"
    } else {
        "等待你决定是否补测磁盘余量。"
    }
    .into();
    let ws = bot.workspace_id.clone();
    let cid = bot.effective_conversation_id();
    let t = s.conversations.get_mut(&ws).unwrap();
    t.logical_conversation_id = cid.clone();
    t.messages=decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[
        {"id":"ask","kind":"user_input","createdAt":"2026-12-22T15:06:00Z","content":"帮我盘点开发缓存和临时目录，先别删除文件。"},
        {"id":"update","kind":"agent_reply","createdAt":"2026-12-22T15:11:00Z","content":"已完成首轮盘点，发现三处旧构建目录。报告里还缺磁盘余量和临时目录的实际占用。"}
    ]})).unwrap()).messages.into();
    let mut d = s.matter_details.remove("r28").unwrap();
    d.number = 1;
    d.title = "盘点本机开发缓存与临时目录".into();
    d.goal = "核对容量和占用，不删除文件。".into();
    d.spec_markdown = d.goal.clone();
    d.worktree_facts = None;
    d.status = if settled { "running" } else { "waiting" }.into();
    let p = s.projections.get_mut(&ws).unwrap();
    p.wire.logical_conversation_id = cid;
    p.items = vec![MatterProjectionItem {
        matter_id: "r28".into(),
        number: Some(1),
        title: d.title.clone(),
        action_ids: if settled { vec![] } else { vec!["a".into()] },
        presentation: Some(MatterPresentationV1 {
            phase: if settled {
                MatterPresentationPhase::Running
            } else {
                MatterPresentationPhase::NeedsUser
            },
            tone: if settled {
                MatterPresentationTone::Active
            } else {
                MatterPresentationTone::Warn
            },
            badge_label: LocalizedText {
                zh: if settled { "进行中" } else { "需要你" }.into(),
                en: "Review".into(),
            },
            ..Default::default()
        }),
        ..Default::default()
    }];
    p.wire.actions = vec![serde_json::from_value(json!({"actionId":"a","kind":"decision_gate","version":1,"subject":{"gateId":"g"},"display":{"zh":"","en":""},"target":"","enabled":true,"priority":0})).unwrap()];
    p.items[0].action_ids = vec!["a".into()];
    let r = &mut d.runs[0];
    r.run_id = "5b39a5e7-f182-4210-8ddc-0ad0231717a6".into();
    r.role_label = "磁盘调研".into();
    r.report_path = Some(format!("runs/{}/report.md", r.run_id));
    r.state = "completed".into();
    r.worktree_path = None;
    r.summary = "已核对三处旧构建目录，尚未检查磁盘余量。".into();
    d.review_target = Some((
        r.route_key(&ws),
        serde_json::from_value(json!({"workspaceId":ws,"sessionId":r.session_id,"conversationId":r.worker_conversation_id,"resultId":"result","reviewRevision":1})).unwrap(),
    ));
    d.run_times.insert(
        r.run_id.clone(),
        ("2026-12-22T15:08:00Z".into(), "2026-12-22T15:11:00Z".into()),
    );
    d.activities = crate::rpc::decode_matter_events(serde_json::from_value(json!({"ok":true,"events":[
        {"seq":1,"kind":"run_started","authorRole":"host","body":"Run started.","runId":r.run_id,"artifactPath":"spec.md","createdAt":"2026-12-22T15:08:00Z"},
        {"seq":2,"kind":"status_changed","authorRole":"host","payload":{"runId":r.run_id,"from":"completed","to":"completed"}},
        {"seq":3,"kind":"run_settled","authorRole":"host","payload":{"runId":r.run_id,"ref":"result"}}
    ]})).unwrap());
    if suite.contains("scrolled") {
        for (i, body) in [
            "先排除正在使用的目录。",
            "已核对运行中的构建。",
            "记录目录最后修改时间。",
            "已整理旧构建目录清单。",
            "请补充磁盘用量。",
            "还需要确认是否允许只读补测。",
        ]
        .iter()
        .enumerate()
        {
            d.activities.extend(crate::rpc::decode_matter_events(serde_json::from_value(json!({"ok":true,"events":[{"seq":i+4,"kind":"comment","authorRole":if i%2==0{"user"}else{"worker"},"body":body,"createdAt":format!("2026-12-22T15:0{i}:00Z")}]})).unwrap()));
        }
    }
    let src: peer_contract::responses::GateView = serde_json::from_value(json!({"gateId":"g","version":1,"status":"open","createdAt":"2026-12-22T15:12:00Z","contextMd":"只读查询容量并按大小排序，不修改或删除任何文件。","questions":[{"questionId":"q","prompt":"是否允许补测磁盘余量和 /tmp 实际占用？","allowFreeText":true,"options":[{"id":"yes","label":"允许补测，只查看、不清理","recommended":true},{"id":"no","label":"先停在这里"}]}]})).unwrap();
    if suite == "r37-privacy-skip-and-natural-settle" {
        // Render a projected fixture. No submission or settlement is performed by capture.
        let source: peer_contract::responses::GateView = serde_json::from_value(json!({"gateId":"g","version":2,"status":"answered","createdAt":"2026-12-22T15:12:00Z","questions":[{"questionId":"lang","prompt":"先分析哪个主题？","options":[{"id":"cn","label":"磁盘容量"},{"id":"en","label":"构建耗时"}]}],"answers":[{"questionId":"lang","optionId":"cn"}],"ownerReplySummary":"主人在对话中回复：我选磁盘容量"})).unwrap();
        d.open_gate = None;
        d.last_answered_gate = crate::rpc::matter::decode_gate(&source, "r28");
        d.decision_source = source;
        p.wire.actions.clear();
        p.items[0].action_ids.clear();
        bot.preview = "收到，先整理磁盘容量。".into();
        t.messages=decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[
            {"id":"ask","kind":"user_input","createdAt":"2026-12-22T15:06:00Z","content":"帮我盘点开发缓存和临时目录，先别删除文件。"},
            {"id":"update","kind":"agent_reply","createdAt":"2026-12-22T15:11:00Z","content":"已自动跳过系统隐私目录。\n\n先分析哪个主题？"},
            {"id":"choice","kind":"user_input","createdAt":"2026-12-22T15:13:00Z","content":"我选磁盘容量"},
            {"id":"follow","kind":"agent_reply","createdAt":"2026-12-22T15:14:00Z","content":"收到，先整理磁盘容量。"}
        ]})).unwrap()).messages.into();
        crate::state::decisions::index::accept(s, d);
        return;
    }
    if suite == "r36-decision-settled-by-main-chat" {
        // Render a projected fixture. No submission or settlement is performed by capture.
        let source: peer_contract::responses::GateView = serde_json::from_value(json!({"gateId":"g","version":2,"status":"answered","createdAt":"2026-12-22T15:12:00Z","questions":[{"questionId":"lang","prompt":"报告使用哪种语言？","options":[{"id":"cn","label":"中文"},{"id":"en","label":"英文"}]}],"answers":[{"questionId":"lang","optionId":"cn"}],"ownerReplySummary":"主人在对话中回复：#1 选中文"})).unwrap();
        d.open_gate = None;
        d.last_answered_gate = crate::rpc::matter::decode_gate(&source, "r28");
        d.decision_source = source;
        p.wire.actions.clear();
        p.items[0].action_ids.clear();
        bot.preview = "收到，报告会用中文整理。".into();
        t.messages=decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[
            {"id":"ask","kind":"user_input","createdAt":"2026-12-22T15:06:00Z","content":"帮我盘点开发缓存和临时目录，先别删除文件。"},
            {"id":"update","kind":"agent_reply","createdAt":"2026-12-22T15:11:00Z","content":"已完成首轮盘点。报告使用哪种语言？"},
            {"id":"choice","kind":"user_input","createdAt":"2026-12-22T15:13:00Z","content":"#1 选中文"},
            {"id":"follow","kind":"agent_reply","createdAt":"2026-12-22T15:14:00Z","content":"收到，报告会用中文整理。"}
        ]})).unwrap()).messages.into();
        crate::state::decisions::index::accept(s, d);
        return;
    }
    d.open_gate = crate::rpc::matter::decode_gate(&src, "r28");
    d.decision_source = src;
    crate::state::decisions::index::accept(s, d);
    if settled {
        // Drive the same rendered command and commit reducer with an isolated response.
        let g = &s.conversations[&ws].decisions[0];
        let req = AnswerDecisionRequest {
            workspace_id: ws.clone(),
            matter_id: g.matter_id.clone(),
            gate_id: g.gate_id.clone(),
            question_id: g.question_id.clone(),
            binding: g.binding.clone(),
            option_id: Some("yes".into()),
            text: None,
        };
        let (method, params) =
            crate::state::decisions::request(s, &req).expect("capture decision action");
        assert_eq!(method, "project.bot.answerDecisionGate");
        assert_eq!(params["expectedVersion"], 1);
        crate::state::decisions::committed(s, &req);
        s.matter_details.get_mut("r28").unwrap().decision_syncing = false;
        let p = s.projections.get_mut(&ws).unwrap();
        p.wire.actions.clear();
        p.items[0].action_ids.clear();
    }
}

pub(super) fn prepare_r41_scrubber(s: &mut crate::state::RuntimeSnapshot) {
    let ws = s.bots[0].workspace_id.clone();
    let mut rows = Vec::new();
    let prompts = [
        "先把主会话的 Frost 主题对比度对齐到 AA",
        "检查侧栏六 Bot 静息 CPU 采样结果",
        "[Image #1] 这个空白是什么原因？",
        "把子 Agent 执行页重复气泡和丢步数修掉",
        "顶栏状态胶囊要和正文保持同一真值源",
        "工作区副条换成 8 位短 SHA 去掉悬空圆点",
        "隔离 worktree 暴露受控 commit_task_changes",
        "蓝点呼吸动画改为共享引用计数时钟",
        "runtime_fields 补上 roster 与 bindings 相等性短路",
        "解除 credentials 和 vault 源码目录误伤",
        "打通 peer_control_workspace_read 跨目录只读",
        "ordinary_read 补入 local.git.query 和 local.image.read",
        "只读沙箱支持 rg、grep 和只读 git status",
        "补充 Frost 对话刻度导航尺与悬停预览浮层",
        "会话内搜索支持 Command+F 和上下循环跳转",
        "验证短对话小于四轮时自动隐身",
        "预览卡中央选中行保留两行完整摘要",
        "搜索命中回合的刻度以品牌蓝轻亮标出",
        "核对五份受保护文件零字节改动",
        "核对原版应用图标逐字节未变化",
        "先补打 r40 checkpoint 本地提交再打 r41",
        "完成 Paper 和 Obsidian 双主题 2x 实拍",
        "确认零新增后台定时器保持空闲 0% CPU",
        "输出最终签名 DMG 和 receipt.md",
    ];
    for (i, prompt) in prompts.iter().enumerate() {
        let min = i % 60;
        let hr = 18 + (i / 60);
        rows.push(json!({
            "id": format!("scrub-u-{i}"),
            "role": "user",
            "content": prompt,
            "createdAt": format!("2026-12-23T{hr:02}:{min:02}:00+08:00"),
        }));
        rows.push(json!({
            "id": format!("scrub-a-{i}"),
            "role": "assistant",
            "content": format!("已完成第 {} 项核对：{}。界面样式与静息性能指标均已达标。", i + 1, prompt.replace("[Image #1] ", "")),
            "createdAt": format!("2026-12-23T{hr:02}:{min:02}:12+08:00"),
        }));
    }
    let decoded = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({"ok":true,"messages": rows})).unwrap(),
    );
    let thread = s.conversations.entry(ws).or_default();
    thread.messages = decoded.messages.into();
    thread.has_older = false;
}

fn prepare_r43_work_panel_single_status(s: &mut crate::state::RuntimeSnapshot) {
    use crate::rpc::{
        LocalizedText, MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1,
        MatterProjectionItem,
    };
    prepare_r42_needs_you(s);
    let ws = s.bots[0].workspace_id.clone();
    if let Some(proj) = s.projections.get_mut(&ws) {
        // Deliberately populate `display.zh` with legacy `· 状态` suffixes to prove
        // `work_panel.rs` renders pure titles with zero duplicated suffix.
        for item in &mut proj.items {
            if item.number == Some(71) {
                item.display = Some(LocalizedText {
                    zh: "#71 排查 #68 查看变更对比无法定位未提交改动 · 需要拍板".into(),
                    en: "#71 Investigate #68 diff view · Decision required".into(),
                });
            } else if item.number == Some(73) {
                item.display = Some(LocalizedText {
                    zh: "#73 核验 r43 伪吊销治理与防闪重构 · 任务进行中".into(),
                    en: "#73 Verify r43 authority and flicker fixes · In progress".into(),
                });
                item.title = "核验 r43 伪吊销治理与防闪重构".into();
            }
        }
        proj.items.push(MatterProjectionItem {
            matter_id: "m-75".into(),
            number: Some(75),
            title: "修复自然语言配置执行引擎与默认参数".into(),
            display: Some(LocalizedText {
                zh: "#75 修复自然语言配置执行引擎与默认参数 · 执行失败".into(),
                en: "#75 Fix natural language engine config · Failed".into(),
            }),
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Failed,
                tone: MatterPresentationTone::Warn,
                badge_label: LocalizedText {
                    zh: "执行中断".into(),
                    en: "Interrupted".into(),
                },
                detail_line: Some(LocalizedText {
                    zh: "运行授权已变更，本轮已安全停止".into(),
                    en: "Runtime authorization changed; stopped safely".into(),
                }),
                duration_ms: Some(480_000),
            }),
            elapsed_label: Some("8m".into()),
            archived: true,
            ..Default::default()
        });
        proj.items.push(MatterProjectionItem {
            matter_id: "m-72".into(),
            number: Some(72),
            title: "在 r42 上复核只读 git 排查与历史读取".into(),
            display: Some(LocalizedText {
                zh: "#72 在 r42 上复核只读 git 排查与历史读取 · 已取消".into(),
                en: "#72 Verify readonly git history on r42 · Cancelled".into(),
            }),
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Failed,
                tone: MatterPresentationTone::Warn,
                badge_label: LocalizedText {
                    zh: "执行中断".into(),
                    en: "Interrupted".into(),
                },
                detail_line: Some(LocalizedText {
                    zh: "执行租约已失效，本轮已安全停止".into(),
                    en: "Execution lease expired; stopped safely".into(),
                }),
                duration_ms: Some(14_000),
            }),
            elapsed_label: Some("14s".into()),
            archived: true,
            ..Default::default()
        });
        proj.items.push(MatterProjectionItem {
            matter_id: "m-60".into(),
            number: Some(60),
            title: "旧草稿（用户手动取消）".into(),
            display: Some(LocalizedText {
                zh: "#60 旧草稿（用户手动取消） · 已取消".into(),
                en: "#60 Old draft (user cancelled) · Cancelled".into(),
            }),
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Cancelled,
                tone: MatterPresentationTone::Neutral,
                badge_label: LocalizedText {
                    zh: "已取消".into(),
                    en: "Cancelled".into(),
                },
                detail_line: None,
                duration_ms: Some(120_000),
            }),
            elapsed_label: Some("2m".into()),
            archived: true,
            ..Default::default()
        });
        // The two interrupted legacy rows still need attention. Only #60 is closed.
        proj.wire.archived_total = Some(1);
    }
    if let Some(conv) = s.conversations.get_mut(&ws) {
        conv.needs_you_banner = None;
    }
}

fn prepare_r43_scrollbar_inset(s: &mut crate::state::RuntimeSnapshot) {
    use serde_json::json;
    prepare_r42_needs_you(s);
    let ws = s.bots[0].workspace_id.clone();
    let mut rows = Vec::new();
    for i in 1..=9 {
        rows.push(json!({
            "id": format!("u-{i}"),
            "kind": "user_input",
            "createdAt": format!("2026-12-23T12:{i:02}:00Z"),
            "content": format!("第 {i} 轮排查：请检查 r43 全界面防闪信号与滚动条位置是否稳定。")
        }));
        rows.push(json!({
            "id": format!("a-{i}"),
            "kind": "agent_reply",
            "createdAt": format!("2026-12-23T12:{i:02}:18Z"),
            "content": format!("第 {i} 轮结果：已完成信号分片与 `same_layout` 瘦身，中栏滚动条已严格止于浮动输入坞上方，不再压住停止按钮。")
        }));
    }
    if let Some(conv) = s.conversations.get_mut(&ws) {
        conv.messages = crate::rpc::decode_read_conversation(
            serde_json::from_value(json!({"ok":true, "messages": rows })).unwrap(),
        )
        .messages
        .into();
        conv.needs_you_banner = None;
        conv.decisions.clear();
        conv.live_turn = Some(crate::rpc::LiveTurnStreamState {
            turn_id: "live-r43".into(),
            phase: "generating".into(),
            finished: false,
            ..Default::default()
        });
    }
}

fn prepare_r42_needs_you(s: &mut crate::state::RuntimeSnapshot) {
    use crate::rpc::{
        BotListSession, DecisionGateCardModel, DecisionGateOption, DecisionGateStatus,
        LocalizedText, MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1,
        MatterProjectionItem, NeedsYouBanner, ProjectionSnapshot,
    };
    use serde_json::json;

    let ws = s.bots[0].workspace_id.clone();
    s.locale = "zh".into();
    s.bots[0].name = Some("大皮".into());
    s.bots[0].profile.display_name = "大皮".into();
    s.bots[0].preview = "需要你拍板 · #71 连续 3 轮无实质进展".into();
    s.bots[0].state.needs_you = 1;
    s.bots[0].state.running = 1;
    s.bots[0].active_sessions = vec![
        BotListSession {
            matter_id: Some("m-71".into()),
            title: "排查 #68 查看变更对比无法定位未提交改动".into(),
            status: "needs_user".into(),
            needs_you: 1,
            updated_at: Some("2026-12-23T12:04:00Z".into()),
            ..Default::default()
        },
        BotListSession {
            matter_id: Some("m-73".into()),
            title: "核验 r42 取消原因细分与心跳退避".into(),
            status: "running".into(),
            needs_you: 0,
            updated_at: Some("2026-12-23T12:05:00Z".into()),
            ..Default::default()
        },
    ];

    let mut proj = ProjectionSnapshot::default();
    proj.wire.archived_total = Some(64);
    proj.items.push(MatterProjectionItem {
        matter_id: "m-71".into(),
        number: Some(71),
        title: "排查 #68 查看变更对比无法定位未提交改动".into(),
        action_ids: vec!["gate-71".into()],
        presentation: Some(MatterPresentationV1 {
            phase: MatterPresentationPhase::NeedsUser,
            tone: MatterPresentationTone::Warn,
            badge_label: LocalizedText {
                zh: "需要你".into(),
                en: "Needs you".into(),
            },
            detail_line: Some(LocalizedText {
                zh: "等待你拍板确认".into(),
                en: "Waiting for your decision".into(),
            }),
            duration_ms: Some(42_000),
        }),
        updated_at: Some("2026-12-23T12:04:00Z".into()),
        elapsed_label: Some("42s".into()),
        ..Default::default()
    });
    proj.items.push(MatterProjectionItem {
        matter_id: "m-73".into(),
        number: Some(73),
        title: "核验 r42 取消原因细分与心跳退避".into(),
        presentation: Some(MatterPresentationV1 {
            phase: MatterPresentationPhase::Running,
            tone: MatterPresentationTone::Active,
            badge_label: LocalizedText {
                zh: "执行中".into(),
                en: "Running".into(),
            },
            detail_line: None,
            duration_ms: None,
        }),
        updated_at: Some("2026-12-23T12:05:00Z".into()),
        elapsed_label: Some("18s".into()),
        ..Default::default()
    });
    proj.wire.actions.push(
        serde_json::from_value(json!({
            "actionId": "gate-71",
            "kind": "decision_gate",
            "version": 1,
            "subject": { "gateId": "gate-71" },
            "display": { "zh": "", "en": "" },
            "target": "",
            "enabled": true,
            "priority": 0
        }))
        .unwrap(),
    );
    s.projections.insert(ws.clone(), proj);

    let gate = DecisionGateCardModel {
        binding: "b-71".into(),
        number: 71,
        created_at: "2026-12-23T12:04:00Z".into(),
        source_turn: Some("a-71".into()),
        gate_id: "gate-71".into(),
        matter_id: "m-71".into(),
        question_id: "autonomous_chain_continue".into(),
        prompt: "连续 3 轮自主推进未取得实质进展，已暂停自动派发，是否继续？".into(),
        context_md: Some(
            "本任务原因明细：第 1 轮提交了与上一轮完全相同的报告与证据；第 2 轮提交了与上一轮完全相同的报告与证据；第 3 轮提交了与上一轮完全相同的报告与证据。".into(),
        ),
        options: vec![
            DecisionGateOption {
                id: "continue_autonomous".into(),
                label: "继续自主推进（清零计数）".into(),
                recommended: true,
            },
            DecisionGateOption {
                id: "pause_for_review".into(),
                label: "先停下，由我查看当前进展".into(),
                recommended: false,
            },
        ],
        allow_free_text: true,
        status: DecisionGateStatus::Open,
        ..Default::default()
    };

    let decoded = crate::rpc::decode_read_conversation(serde_json::from_value(json!({
        "ok": true,
        "messages": [
            {
                "id": "u-71",
                "kind": "user_input",
                "createdAt": "2026-12-23T12:00:00Z",
                "content": "继续排查 #68 查看变更对比无法定位未提交改动的问题，并同步跟进 #73 心跳退避。"
            },
            {
                "id": "a-71",
                "kind": "agent_reply",
                "createdAt": "2026-12-23T12:04:00Z",
                "content": "任务 #71「排查 #68 查看变更对比无法定位未提交改动」已结算，但已触发「连续 3 轮无实质进展」防空转熔断。本任务原因明细：第 1 轮提交了与上一轮完全相同的报告与证据，未产生新改动；第 2 轮提交了与上一轮完全相同的报告与证据，未产生新改动；第 3 轮提交了与上一轮完全相同的报告与证据，未产生新改动。已暂停自动派发下一步，并在该任务上挂起「需要你拍板」卡片：选择「继续自主推进（清零计数）」或引用本任务回复即可重置该任务计数并恢复推进。"
            }
        ]
    })).unwrap());
    let thread = s.conversations.entry(ws).or_default();
    thread.messages = decoded.messages.into();
    thread.has_older = false;
    thread.needs_you_banner = Some(NeedsYouBanner {
        matter_id: "m-71".into(),
        action_id: gate.row_id(),
        summary: "· #71 连续 3 轮自主推进未取得实质进展，已暂停自动派发，是否继续？".into(),
        focus_decision: true,
    });
    thread.decisions = vec![gate];
}

fn prepare_r41_subagent(s: &mut crate::state::RuntimeSnapshot, suite: &str) {
    use crate::rpc::{MatterDetailSnapshot, MatterRunItem, MatterWorktreeFacts};
    let awaiting = suite == "r41-subagent-awaiting-outcome-parity";
    let ws = s.bots[0].workspace_id.clone();
    s.bots[0].path = String::new();
    let wt_path = "/Users/demo/.peer-agent/goal-plans/worktrees/w-r41".to_owned();
    let full_sha = "9010cd823241f1abbd63ebf32cd3a42e2912070c".to_owned();
    let run = MatterRunItem {
        session_id: "r28-run".into(),
        run_id: "r28-0".into(),
        worker_conversation_id: Some("worker-r41".into()),
        role_label: "子 Agent".into(),
        state: if awaiting { "unknown" } else { "settled" }.into(),
        host_status: Some(
            if awaiting {
                "awaiting_outcome"
            } else {
                "cancelled"
            }
            .into(),
        ),
        failure_code: awaiting.then(|| "execution_outcome_unknown".into()),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("medium".into()),
        executor_kind: "codex".into(),
        worktree_path: Some(wt_path.clone()),
        base_sha: Some(full_sha.clone()),
        summary: if awaiting {
            "执行收尾未获回执确认，等待核对。"
        } else {
            "已按请求取消。"
        }
        .into(),
        ..Default::default()
    };
    s.matter_details.insert(
        "r28".into(),
        MatterDetailSnapshot {
            workspace_id: ws,
            matter_id: "r28".into(),
            number: 69,
            title: "用执行预设和本轮职责替代界面上的「子 Agent」".into(),
            goal: "验证取消态与待核对态顶栏/正文一致、零重复气泡、短 SHA 与零悬空圆点。".into(),
            spec_markdown: "r41 隔离实拍夹具。".into(),
            runs: vec![run],
            status: if awaiting {
                "awaiting_outcome"
            } else {
                "cancelled"
            }
            .into(),
            worktree_facts: Some(MatterWorktreeFacts {
                worktree_path: Some(wt_path),
                base_ref: Some(full_sha),
                branch: None,
                ..Default::default()
            }),
            ..Default::default()
        },
    );
}

fn prepare_groups(s: &mut crate::state::RuntimeSnapshot, dir: &Path, suite: &str) {
    use serde_json::json;
    composer_capture::prepare_actions(s, dir);
    let names = ["小林", "设计", "客户端"];
    let mut members = Vec::new();
    for (b, n) in s.bots.iter_mut().skip(1).zip(names) {
        b.name = Some(n.into());
        b.profile.display_name = n.into();
        b.preview = String::new();
        members.push(json!({"botId":b.workspace_id,"name":n}));
    }
    let a = s.bots[1].workspace_id.clone();
    let b = s.bots[2].workspace_id.clone();
    let c = s.conversations.get_mut(&a).unwrap();
    c.draft_quote = None;
    c.draft_attachments.clear();
    c.live_turn = None;
    let approval = suite == "r40-group-approval-card";
    let answer = if approval {
        "我会把设计和客户端拉进同一个群，先请设计说明复现条件。请确认下面的成员和开场白。"
    } else {
        "已创建「切换闪屏会诊」，并请设计先说明复现条件。你可以在群里查看讨论，随时补充信息。"
    };
    c.messages=crate::rpc::decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[
        {"id":"ask","kind":"user_input","createdAt":"2026-12-23T01:35:00Z","content":"让设计和客户端一起看看切换闪屏的问题，我想旁听。"},
        {"id":"reply","kind":"agent_reply","createdAt":"2026-12-23T01:35:12Z","content":answer}
    ]})).unwrap()).messages.into();
    let opening = "请设计先说明闪屏的复现条件，再交给客户端定位。";
    let title = "切换闪屏会诊";
    s.groups.clear();
    if approval {
        c.pending=std::sync::Arc::new(vec![crate::state::approvals::Pending{
            id:"capture-group".into(),session:String::new(),created_at:String::new(),title:"local.group.create".into(),policy:json!(1),actions:vec!["allow_once".into(),"deny".into()],obligation:false,upload:false,
            review:json!({"groupReview":{"version":1,"action":"group_create","digest":"capture","actorBotId":a,"members":members,"title":title,"text":opening,"replyToBotId":b}}).to_string(),
            ..Default::default()
        }]);
        return;
    }
    c.pending = Default::default();
    let id = "grp-v020-train";
    let meta = json!({"id":id,"memberBotIds":members.iter().map(|m|m["botId"].clone()).collect::<Vec<_>>(),"title":title,"revision":1,"createdByBotId":a,"createdByName":names[0],"coordinatorBotId":a});
    s.groups.push(serde_json::from_value(json!({"meta":meta,"latestSeq":3,"botReceipt":{"actorBotId":a,"groupChatId":id,"status":"accepted","messageId":"opening","seq":2}})).unwrap());
    let events=crate::rpc::decode_group_window(serde_json::from_value(json!({"ok":true,"latestSeq":3,"snapshotSeq":3,"events":[
        {"groupId":id,"seq":1,"eventId":"create","authorKind":"system","type":"member_changed","at":"","payload":{"meta":meta}},
        {"groupId":id,"seq":2,"eventId":"opening","messageId":"opening","authorKind":"bot","authorBotId":a,"type":"bot_message","at":"","payload":{"authorName":names[0],"text":opening}},
        {"groupId":id,"seq":3,"eventId":"reply","messageId":"reply","authorKind":"bot","authorBotId":b,"type":"bot_message","at":"","payload":{"authorName":names[1],"text":"深色模式下，从项目详情快速切回列表时，第一帧会短暂显示白底。请客户端检查背景色的应用时机。"}}
    ]})).unwrap()).events;
    s.group_threads.insert(
        id.into(),
        crate::state::GroupThreadState {
            read: crate::state::reads::Window::ready(),
            events: events.into(),
            latest_seq: 3,
            ..Default::default()
        },
    );
}

fn prepare_r44_matter_threads_and_sidebar(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    use crate::rpc::{
        LocalizedText, MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1,
        MatterProjectionItem,
    };
    use peer_contract::common::ActiveWorkerRow;
    use peer_contract::responses::WorkerThreadSummary;
    prepare_r28(s, dir, "r29-matter-narrow-running");
    // Swap so the Matter-owning Bot sits at slot 0 and matches `select_bot_idx: Some(0)`.
    s.bots.swap(0, 1);
    s.locale = "zh".into();
    let ws = s.bots[0].workspace_id.clone();
    s.bots[0].name = Some("大皮".into());
    s.bots[0].profile.display_name = "大皮".into();
    s.bots[0].preview = "2 条子线程执行中 · #71 待你拍板".into();
    s.bots[0].state.running = 2;
    s.bots[0].state.needs_you = 1;
    // Sidebar renders ONLY live sub-workers; resting / waiting Matters stay out of this list.
    s.bots[0].active_workers = vec![
        ActiveWorkerRow {
            run_id: "w-run-1".into(),
            session_id: "sess-w1".into(),
            follow_up_epoch: 0,
            matter_id: Some("r28".into()),
            matter_seq: Some(74),
            title: "核对隔离工作树差异与测试".into(),
            status: "running".into(),
            runtime_id: "codex".into(),
            model_id: Some("gpt-6.3-astra".into()),
            started_at: Some("2026-12-24T06:58:00Z".into()),
            elapsed_sec: 42,
            is_standalone: false,
            ..Default::default()
        },
        ActiveWorkerRow {
            run_id: "w-run-2".into(),
            session_id: "sess-w2".into(),
            follow_up_epoch: 1,
            matter_id: Some("r28".into()),
            matter_seq: Some(74),
            title: "修复权限拦截并补全边界".into(),
            status: "queued".into(),
            runtime_id: "claude_code".into(),
            model_id: Some("claude-sonnet-4-6".into()),
            started_at: Some("2026-12-24T06:55:35Z".into()),
            elapsed_sec: 145,
            is_standalone: false,
            ..Default::default()
        },
    ];
    for bot in s.bots.iter_mut().skip(1) {
        bot.active_workers.clear();
        bot.state.running = 0;
    }

    let proj = s.projections.entry(ws.clone()).or_default();
    proj.wire.archived_total = Some(64);
    proj.items = vec![
        MatterProjectionItem {
            matter_id: "r28".into(),
            number: Some(74),
            title: "核验四引擎只读排查与工作线程胶囊阵".into(),
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Running,
                tone: MatterPresentationTone::Active,
                badge_label: LocalizedText {
                    zh: "执行中".into(),
                    en: "Running".into(),
                },
                detail_line: None,
                duration_ms: None,
            }),
            elapsed_label: Some("1m 18s".into()),
            ..Default::default()
        },
        MatterProjectionItem {
            matter_id: "m-71".into(),
            number: Some(71),
            title: "确认隔离分支合入策略".into(),
            action_ids: vec!["gate-71".into()],
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::NeedsUser,
                tone: MatterPresentationTone::Warn,
                badge_label: LocalizedText {
                    zh: "需要你".into(),
                    en: "Needs you".into(),
                },
                detail_line: Some(LocalizedText {
                    zh: "等待你拍板确认".into(),
                    en: "Waiting for decision".into(),
                }),
                duration_ms: None,
            }),
            elapsed_label: Some("42s".into()),
            ..Default::default()
        },
    ];

    if let Some(d) = s.matter_details.get_mut("r28") {
        d.workspace_id = ws;
        d.number = 74;
        d.title = "核验四引擎只读排查与工作线程胶囊阵".into();
        d.status = "running".into();
        d.worker_runs = vec![
            WorkerThreadSummary {
                run_id: "w-run-1".into(),
                session_id: "sess-w1".into(),
                follow_up_epoch: 0,
                title: "核对隔离工作树差异与测试".into(),
                status: "running".into(),
                runtime_id: "codex".into(),
                model_id: Some("gpt-6.3-astra".into()),
                reasoning_effort: Some("high".into()),
                duration_ms: Some(42_000),
                is_active: true,
                is_read_only: false,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "w-run-2".into(),
                session_id: "sess-w2".into(),
                follow_up_epoch: 1,
                title: "复核 Codex 冻结回执一致性".into(),
                status: "awaiting_outcome".into(),
                runtime_id: "codex".into(),
                model_id: Some("gpt-6.3-astra".into()),
                reasoning_effort: Some("high".into()),
                duration_ms: Some(78_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "w-run-3".into(),
                session_id: "sess-w3".into(),
                follow_up_epoch: 0,
                title: "盘点只读排查命令矩阵".into(),
                status: "completed".into(),
                runtime_id: "peer".into(),
                model_id: Some("claude-sonnet-4-6".into()),
                duration_ms: Some(185_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "w-run-4".into(),
                session_id: "sess-w4".into(),
                follow_up_epoch: 0,
                title: "复核旧版缓存兼容性".into(),
                status: "failed".into(),
                runtime_id: "antigravity_acp".into(),
                model_id: Some("Gemini Pro".into()),
                duration_ms: Some(28_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "w-run-5".into(),
                session_id: "sess-w5".into(),
                follow_up_epoch: 0,
                title: "首轮全量文档扫描".into(),
                status: "cancelled".into(),
                runtime_id: "codex".into(),
                duration_ms: Some(15_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "w-run-6".into(),
                session_id: "sess-w6".into(),
                follow_up_epoch: 0,
                title: "整理变更基线清单".into(),
                status: "completed".into(),
                runtime_id: "peer".into(),
                duration_ms: Some(54_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
        ];
    }
    s.column_widths = Some([248, 438]);
}

fn prepare_r177(s: &mut crate::state::RuntimeSnapshot, dir: &Path, unknown: bool) {
    prepare_r46_paused_queue_after_stop(s, dir);
    let bot = &mut s.bots[1];
    bot.preview = "请帮我整理今天的会议记录。".into();
    let ws = bot.workspace_id.clone();
    let logical = bot.effective_conversation_id();
    let thread = s.conversations.get_mut(&ws).unwrap();
    thread.logical_conversation_id = logical.clone();
    let mut messages = vec![
        json!({"id":"m","inputId":"entry","role":"user","kind":"user_input","content":bot.preview}),
    ];
    if unknown {
        let p = &mut s.projections.entry(ws).or_default().wire;
        p.logical_conversation_id = logical;
        p.attempts=vec![serde_json::from_value(json!({"inputId":"entry","state":"effect_unknown","attemptId":"turn","version":4,"retryable":false,"actionIds":["reconcile"]})).unwrap()];
        p.actions=vec![serde_json::from_value(json!({"actionId":"reconcile","kind":"reconcile","subject":{"attemptId":"turn"},"enabled":true,"version":4,"display":{"zh":"","en":""},"target":"","priority":0})).unwrap()];
    } else {
        messages.push(json!({"id":"failure","kind":"system_card","card":"agent_unavailable","role":"assistant","turnId":"turn","replyTo":["m"],"meta":{"diagnostic":{"causeCode":"TIMELINE_FAILED","retryable":false}}}));
    }
    thread.messages = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({"ok":true,"messages":messages})).unwrap(),
    )
    .messages
    .into();
}

fn prepare_r46_paused_queue_after_stop(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    composer_capture::prepare(s, false, dir);
    s.locale = "zh".into();
    s.column_widths = Some([248, 320]);
    let bot = &mut s.bots[1];
    let ws = bot.workspace_id.clone();
    bot.name = Some("大皮".into());
    bot.profile.display_name = "大皮".into();
    bot.state = crate::rpc::BotStateSummary::default();
    bot.active_runtime_binding = Some(crate::rpc::RuntimeBinding {
        kind: "acp".into(),
        acp_product_id: Some("antigravity-acp".into()),
        instance_id: Some("antigravity-acp-default".into()),
        model: Some("gemini-4-neon".into()),
        effort: Some("xhigh".into()),
        ..Default::default()
    });
    bot.preview = "已停止当前回合 · 排队消息已暂停".into();
    let logical = bot.logical_conversation_id.clone();
    let thread = s.conversations.entry(ws).or_default();
    thread.read = crate::state::reads::Window::ready();
    thread.logical_conversation_id = logical;
    thread.active_runtime = bot.active_runtime_binding.clone();
    thread.live_turn = None;
    thread.has_preparing_attempt = false;
    thread.draft_attachments.clear();
    thread.draft_quote = None;
    thread.messages = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({
            "ok": true,
            "messages": [
                {
                    "id": "r46-p-u1",
                    "inputId": "r46-p-u1",
                    "kind": "user_input",
                    "createdAt": "2026-12-26T09:05:00Z",
                    "content": "按单一状态机架构梳理主聊排队与停止后保队策略。"
                },
                {
                    "id": "r46-p-a1",
                    "kind": "agent_reply",
                    "createdAt": "2026-12-26T09:05:18Z",
                    "content": "已在上一轮收到停止指令并安全收尾。下方 1 条排队消息已暂停自动发送，可继续编辑、删除或点击「继续发送」。"
                }
            ]
        }))
        .unwrap(),
    )
    .messages
    .into();
}

fn prepare_r46_runtime_picker_zero_composer_shrink(
    s: &mut crate::state::RuntimeSnapshot,
    dir: &Path,
) {
    composer_capture::prepare(s, false, dir);
    s.locale = "zh".into();
    s.column_widths = Some([248, 320]);
    let bot = &mut s.bots[1];
    let ws = bot.workspace_id.clone();
    bot.name = Some("大皮".into());
    bot.profile.display_name = "大皮".into();
    bot.active_runtime_binding = Some(crate::rpc::RuntimeBinding {
        kind: "codex".into(),
        instance_id: Some("local:codex".into()),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("medium".into()),
        ..Default::default()
    });
    let logical = bot.logical_conversation_id.clone();
    let thread = s.conversations.entry(ws).or_default();
    thread.read = crate::state::reads::Window::ready();
    thread.logical_conversation_id = logical;
    thread.active_runtime = bot.active_runtime_binding.clone();
    thread.live_turn = None;
    thread.has_preparing_attempt = false;
    thread.messages = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({
            "ok": true,
            "messages": [
                {
                    "id": "r46-g-u1",
                    "inputId": "r46-g-u1",
                    "kind": "user_input",
                    "createdAt": "2026-12-26T09:08:00Z",
                    "content": "验证打开模型选择浮层时，输入框高度 0 塌缩且浮层与模型按钮右侧对齐。"
                },
                {
                    "id": "r46-g-a1",
                    "kind": "agent_reply",
                    "createdAt": "2026-12-26T09:08:12Z",
                    "content": "已锁定几何不变量 G1–G4：顶栏左胶囊已合并机器人设置入口、右侧已去重，模型浮层与按钮保持 6pt 间隔。"
                }
            ]
        }))
        .unwrap(),
    )
    .messages
    .into();
}

fn prepare_r46_single_processing_and_auto_drain(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    prepare_r45h_single_processing_multi_step(s, dir);
}

fn prepare_r45h_single_processing_multi_step(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    composer_capture::prepare(s, false, dir);
    s.locale = "zh".into();
    s.column_widths = Some([248, 320]);
    let bot = &mut s.bots[1];
    let ws = bot.workspace_id.clone();
    bot.name = Some("大皮".into());
    bot.profile.display_name = "大皮".into();
    bot.state = crate::rpc::BotStateSummary {
        running: 1,
        ..Default::default()
    };
    bot.active_runtime_binding = Some(crate::rpc::RuntimeBinding {
        kind: "acp".into(),
        acp_product_id: Some("antigravity-acp".into()),
        instance_id: Some("antigravity-acp-default".into()),
        model: Some("gemini-4-neon".into()),
        effort: Some("xhigh".into()),
        ..Default::default()
    });
    bot.preview = "正在执行 11 步 CLI-First 任务书巡检…".into();
    let logical = bot.logical_conversation_id.clone();
    let thread = s.conversations.entry(ws.clone()).or_default();
    thread.read = crate::state::reads::Window::ready();
    thread.logical_conversation_id = logical.clone();
    thread.active_runtime = bot.active_runtime_binding.clone();
    thread.draft_attachments.clear();
    thread.draft_quote = None;
    thread.messages = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({
            "ok": true,
            "messages": [
                {
                    "id": "r45h-u1",
                    "inputId": "r45h-u1",
                    "kind": "user_input",
                    "createdAt": "2026-12-26T00:39:00Z",
                    "content": "继续清理一下任务书"
                }
            ]
        }))
        .unwrap(),
    )
    .messages
    .into();
    // Seed a shadow `processing:` row BEFORE merging the live 11-step ACP activity to
    // prove visually at 2x Retina that `merge_bot_activity` + `display_rows` deduplicate
    // strictly to ONE `[Antigravity icon] 正在处理…` above `● 11 步 查看过程记录 >`.
    thread.messages.push(crate::rpc::ConversationMessage {
        id: "processing:r45h-u1".into(),
        role: crate::rpc::ConversationRole::Assistant,
        content: String::new(),
        streaming: true,
        delivery_state: crate::rpc::DeliveryReceiptState::Responding,
        ..Default::default()
    });
    let segments: Vec<serde_json::Value> = (1..=11)
        .map(|i| {
            let cmd = match i {
                1 => "peer matter list --json".to_owned(),
                11 => "peer worktree list --json".to_owned(),
                n => format!("peer matter read {} --json", 78 + n),
            };
            json!({
                "kind": "tool",
                "id": format!("r45h-step-{i}"),
                "name": cmd,
                "status": if i == 11 { "running" } else { "completed" },
                "durationMs": 95 + i * 28,
                "trace": {
                    "verb": "bash",
                    "commandPreview": cmd,
                }
            })
        })
        .collect();
    crate::state::merge_bot_activity(
        s,
        crate::rpc::BotActivityNotification::from_params(&json!({
            "workspaceId": ws,
            "status": "active",
            "activity": {
                "turnId": "r45h-live-turn",
                "conversationId": logical,
                "phase": "thinking",
                "revision": 11,
                "elapsedMs": 18400,
                "replyText": "",
                "replyTo": ["r45h-u1"],
                "segments": segments,
                "runtimeContextUsage": { "used": 14800, "size": 1000000 }
            }
        }))
        .unwrap(),
    );
}

fn prepare_r45g_mainchat_queued_tray(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    composer_capture::prepare(s, false, dir);
    s.locale = "zh".into();
    s.column_widths = Some([248, 320]);
    let bot = &mut s.bots[1];
    let ws = bot.workspace_id.clone();
    bot.name = Some("大皮".into());
    bot.profile.display_name = "大皮".into();
    bot.state = crate::rpc::BotStateSummary {
        running: 1,
        ..Default::default()
    };
    bot.preview = "正在分析主聊排队托盘与并发读写链路…".into();
    let logical = bot.logical_conversation_id.clone();
    let thread = s.conversations.entry(ws.clone()).or_default();
    thread.read = crate::state::reads::Window::ready();
    thread.logical_conversation_id = logical;
    thread.active_runtime = Some(crate::rpc::RuntimeBinding {
        kind: "codex".into(),
        instance_id: Some("local:codex".into()),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("high".into()),
        ..Default::default()
    });
    thread.draft_attachments.clear();
    thread.draft_quote = None;
    thread.messages = crate::rpc::decode_read_conversation(
        serde_json::from_value(json!({
            "ok": true,
            "messages": [
                {
                    "id": "r45g-u1",
                    "kind": "user_input",
                    "createdAt": "2026-12-25T12:38:00Z",
                    "content": "请帮我核对 v11 迁移幂等性、open_live_readonly 并发读链路，以及全壳流式零重挂门禁。"
                },
                {
                    "id": "r45g-a1",
                    "kind": "agent_reply",
                    "createdAt": "2026-12-25T12:38:12Z",
                    "content": "收到，我先核查 `matters.sqlite` 的 `v10 -> v11` 增量建表与 `open_live_readonly` 版本门禁，再顺带确认 `CenterColumn`、`ScrollView` 与 `Composer` 在连续增量流和排队托盘展开期保持单次挂载。"
                }
            ]
        }))
        .unwrap(),
    )
    .messages
    .into();
    crate::state::merge_bot_activity(
        s,
        crate::rpc::BotActivityNotification::from_params(&json!({
            "workspaceId": ws,
            "status": "active",
            "activity": {
                "turnId": "r45g-live-turn",
                "conversationId": "",
                "phase": "responding",
                "revision": 4,
                "elapsedMs": 14200,
                "replyText": "正在逐项核对 `worker_deliveries` 的原子事务与单测覆盖，完成后会自动发送下方排队消息…",
                "replyTo": ["r45g-u1"],
                "runtimeContextUsage": { "used": 26400, "size": 258400 }
            }
        }))
        .unwrap(),
    );
}

fn prepare_r45g_subworker_followup_and_queue(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    prepare_r44_task_workspace_siblings(s, dir);
    s.locale = "zh".into();
    if let Some(d) = s.matter_details.get_mut("r28") {
        d.number = 92;
        d.title = "子 Worker 原地续聊与四引擎排队平权核验".into();
        d.goal = "核验 v11 递送队列、四引擎原地续聊与防乱序托盘交互".into();
        d.spec_markdown = "# #92 子 Worker 原地续聊与四引擎排队平权核验\n\n\
## 目标\n在当前工作树核对 `v11` `worker_delivery_heads` / `worker_deliveries` / `worker_epoch_results` 原子迁移、Codex `turn/steer` 竞态回退，以及 Claude Code / ACP 不静默杀工具的排队保护。\n\n\
## 验收标准\n1. 4 引擎 × 5 状态（20 格）矩阵单测全绿。\n\
2. 10,000-seed DST（`INV-13..16`）零违例。\n\
3. 主聊与子 Worker 执行现场共享 1:1 `排队消息` 托盘，零重挂闪烁。".into();
        d.done_means = vec!["核验 4 引擎原地续聊、20 格矩阵与 10,000-seed DST 全绿。".into()];
        d.status = "in_progress".into();
        d.runs[0].role_label = "原地续聊 · 第 2 轮核验".into();
        d.runs[0].state = "running".into();
        d.runs[0].host_status = Some("running".into());
        d.runs[0].follow_up_epoch = 1;
        d.runs[0].executor_kind = "codex".into();
        d.runs[0].model = Some("gpt-6.3-astra".into());
        d.runs[0].effort = Some("high".into());
        d.runs[0].is_read_only = false;
        if let Some(first) = d.worker_runs.first_mut() {
            first.follow_up_epoch = 1;
            first.title = "原地续聊 · 第 2 轮核验".into();
            first.status = "running".into();
            first.is_active = true;
            first.is_read_only = false;
        }
    }
}

pub(super) fn prepare_queues(
    bridge: &crate::state::RuntimeBridge,
    s: &crate::state::RuntimeSnapshot,
    suite: &str,
) {
    use peer_contract::worker_delivery::{QueuedAttachmentMeta, WorkerDeliveryEngineKind};
    let Some(bot) = s.bots.get(1) else {
        return;
    };
    let ws = bot.workspace_id.clone();
    if matches!(
        suite,
        "r46-paused-queue-after-stop" | "r177-history" | "r177-unknown"
    ) {
        use peer_contract::worker_delivery::{
            ExecutionSlotPhaseWire, QueueDeltaNotification, QueueDrainPolicyWire,
            QueuedMessageItem, WorkerDeliveryTargetKind,
        };
        let conv = bot.effective_conversation_id();
        let pixels: Vec<u8> = (0..112 * 112)
            .flat_map(|n| {
                let (x, y) = ((n % 112) as f32, (n / 112) as f32);
                if y < 22.0 {
                    [236u8, 237, 241, 255]
                } else if x > 18.0 && x < 94.0 && y > 34.0 && y < 90.0 {
                    [248, 249, 251, 255]
                } else {
                    [222, 224, 230, 255]
                }
            })
            .collect();
        use base64::Engine;
        let thumb_b64 = base64::engine::general_purpose::STANDARD
            .encode(nsh_core::image::rgba_png(112, 112, &pixels));
        bridge.worker_queues.apply_delta(QueueDeltaNotification {
            workspace_id: ws,
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conv.clone(),
            engine_kind: WorkerDeliveryEngineKind::Acp,
            supports_mid_turn_steer: false,
            can_steer_live: false,
            head_state: "idle".into(),
            current_epoch: 1,
            revision: 3,
            items: {
                let item = QueuedMessageItem {
                    queue_id: "cap-r46-paused-1".into(),
                    target_kind: WorkerDeliveryTargetKind::MainChat,
                    target_id: conv,
                    seq: 1,
                    priority_rank: 0,
                    preview_text: "等我检查完顶部胶囊合并后再继续执行这句追问。".into(),
                    full_text: "等我检查完顶部胶囊合并后再继续执行这句追问。".into(),
                    attachment_count: 1,
                    attachments: vec![QueuedAttachmentMeta {
                        id: "cap-r46-thumb".into(),
                        kind: "image".into(),
                        name: "header-spec.png".into(),
                        mime_type: Some("image/png".into()),
                        path: None,
                        data_url: Some(format!("data:image/png;base64,{thumb_b64}")),
                        size_bytes: Some(3840),
                    }],
                    created_at_ms: 1_798_247_400_000,
                    can_steer_live: false,
                    supports_mid_turn_steer: false,
                    engine_kind: WorkerDeliveryEngineKind::Acp,
                    status: "queued".into(),
                    version: 1,
                };
                if suite.starts_with("r177-") {
                    let mut second = item.clone();
                    second.queue_id = "cap-r177-second".into();
                    second.seq = 2;
                    second.attachments.clear();
                    second.attachment_count = 0;
                    second.preview_text = "列出下次会议前要完成的事项。".into();
                    second.full_text = second.preview_text.clone();
                    let mut first = item;
                    first.preview_text = "请再看一下附件中的议程。".into();
                    first.full_text = first.preview_text.clone();
                    vec![first, second]
                } else {
                    vec![item]
                }
            },
            slot_phase: Some(if suite.starts_with("r177-") {
                ExecutionSlotPhaseWire::RecoveryBlocked
            } else {
                ExecutionSlotPhaseWire::Idle
            }),
            active_turn_id: None,
            has_visible_text: Some(false),
            drain_policy: Some(if suite.starts_with("r177-") {
                QueueDrainPolicyWire::PausedAfterFailure
            } else {
                QueueDrainPolicyWire::PausedAfterStop
            }),
            drain_pause_reason: Some(
                match suite {
                    "r177-history" => "HistoricalSourceUnavailable",
                    "r177-unknown" => "effect_unknown:turn",
                    _ => "user_stop",
                }
                .into(),
            ),
            state_revision: Some(12),
            background: (suite == "r46-paused-queue-after-stop").then(Default::default),
        });
    } else if suite == "r46-single-processing-and-auto-drain" {
        use peer_contract::worker_delivery::{
            BackgroundCoordSummaryWire, ExecutionSlotPhaseWire, QueueDeltaNotification,
            QueueDrainPolicyWire, QueuedMessageItem, WorkerDeliveryTargetKind,
        };
        let conv = bot.effective_conversation_id();
        bridge.worker_queues.apply_delta(QueueDeltaNotification {
            workspace_id: ws,
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conv.clone(),
            engine_kind: WorkerDeliveryEngineKind::Acp,
            supports_mid_turn_steer: false,
            can_steer_live: false,
            head_state: "running".into(),
            current_epoch: 1,
            revision: 4,
            items: vec![QueuedMessageItem {
                queue_id: "cap-r46-auto-1".into(),
                target_kind: WorkerDeliveryTargetKind::MainChat,
                target_id: conv,
                seq: 1,
                priority_rank: 0,
                preview_text: "本轮结束后请自动出队发送这条排队消息并核对 #92 提交记录。".into(),
                full_text: "本轮结束后请自动出队发送这条排队消息并核对 #92 提交记录。".into(),
                attachment_count: 0,
                attachments: Vec::new(),
                created_at_ms: 1_798_247_450_000,
                can_steer_live: false,
                supports_mid_turn_steer: false,
                engine_kind: WorkerDeliveryEngineKind::Acp,
                status: "queued".into(),
                version: 1,
            }],
            slot_phase: Some(ExecutionSlotPhaseWire::StreamingOrTools),
            active_turn_id: Some("r45h-live-turn".into()),
            has_visible_text: Some(false),
            drain_policy: Some(QueueDrainPolicyWire::Auto),
            drain_pause_reason: None,
            state_revision: Some(14),
            background: Some(BackgroundCoordSummaryWire {
                active_workers: 1,
                ready_wakes: 0,
                pending_user_gates: 0,
            }),
        });
    } else if suite == "r45g-mainchat-queued-tray" {
        let pixels: Vec<u8> = (0..112 * 112)
            .flat_map(|n| {
                let (x, y) = ((n % 112) as f32, (n / 112) as f32);
                let top_bar = y < 22.0;
                let card = x > 14.0 && x < 98.0 && y > 32.0 && y < 94.0;
                let accent = x > 22.0 && x < 54.0 && y > 44.0 && y < 74.0;
                if top_bar {
                    [236u8, 237, 241, 255]
                } else if accent {
                    [62, 128, 118, 255]
                } else if card {
                    [250, 250, 252, 255]
                } else {
                    [224, 226, 232, 255]
                }
            })
            .collect();
        use base64::Engine;
        let thumb_b64 = base64::engine::general_purpose::STANDARD
            .encode(nsh_core::image::rgba_png(112, 112, &pixels));
        let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(
            ws,
            bot.effective_conversation_id(),
        );
        bridge.worker_queues.optimistic_enqueue(
            &qkey,
            "cap-q-1".into(),
            "对照这张界面截图，检查排队消息卡与输入坞圆角间距和图标居中。".into(),
            vec![QueuedAttachmentMeta {
                id: "cap-thumb-1".into(),
                kind: "image".into(),
                name: "queue-spec.png".into(),
                mime_type: Some("image/png".into()),
                path: None,
                data_url: Some(format!("data:image/png;base64,{thumb_b64}")),
                size_bytes: Some(4096),
            }],
            WorkerDeliveryEngineKind::Codex,
            true,
            1_798_202_400_000,
        );
        bridge.worker_queues.optimistic_enqueue(
            &qkey,
            "cap-q-2".into(),
            "全部门禁跑绿后生成 r45g 签名包并补全交付证据报告。".into(),
            Vec::new(),
            WorkerDeliveryEngineKind::Codex,
            true,
            1_798_202_405_000,
        );
    } else if suite == "r45g-subworker-followup-and-queue" {
        let run_id = s
            .matter_details
            .get("r28")
            .and_then(|d| d.runs.first())
            .map(|r| r.run_id.clone())
            .unwrap_or_else(|| "capture-run".into());
        let qkey = crate::state::worker_queue::QueueTargetKey::matter_run(ws, run_id);
        bridge.worker_queues.optimistic_enqueue(
            &qkey,
            "cap-wk-1".into(),
            "顺手复核只读隔离下的写需求提示，确认不会越权改文件。".into(),
            Vec::new(),
            WorkerDeliveryEngineKind::Codex,
            true,
            1_798_202_410_000,
        );
        bridge.worker_queues.optimistic_enqueue(
            &qkey,
            "cap-wk-2".into(),
            "第 2 轮完成后把结构化结论同步回传给主持 Bot。".into(),
            Vec::new(),
            WorkerDeliveryEngineKind::Codex,
            true,
            1_798_202_415_000,
        );
    }
}

fn prepare_r44_task_workspace_siblings(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    use peer_contract::responses::WorkerThreadSummary;
    prepare_r28(s, dir, "r34-task-workspace-completed-delivery");
    s.locale = "zh".into();
    let ws = s.bots[1].workspace_id.clone();
    if let Some(d) = s.matter_details.get_mut("r28") {
        d.number = 74;
        d.title = "盘点本机开发缓存与临时目录".into();
        d.done_means = vec!["列出超过 1 GB 的开发缓存，标明占用情况，不删除文件。".into()];
        d.status = "completed".into();
        d.runs[0].role_label = "复查余量与只读权限".into();
        d.runs[0].state = "completed".into();
        d.runs[0].host_status = Some("completed".into());
        d.runs[0].executor_kind = "codex".into();
        d.runs[0].model = Some("gpt-6.3-astra".into());
        d.runs[0].effort = Some("high".into());
        d.run_times.insert(
            d.runs[0].run_id.clone(),
            ("2026-12-23T03:52:00Z".into(), "2026-12-23T03:55:00Z".into()),
        );
        d.worker_runs = vec![
            WorkerThreadSummary {
                run_id: d.runs[0].run_id.clone(),
                session_id: d.runs[0].session_id.clone(),
                follow_up_epoch: d.runs[0].follow_up_epoch,
                title: "复查余量与只读权限".into(),
                status: "completed".into(),
                runtime_id: "codex".into(),
                model_id: Some("gpt-6.3-astra".into()),
                reasoning_effort: Some("high".into()),
                duration_ms: Some(180_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "sib-2".into(),
                session_id: "sess-sib-2".into(),
                follow_up_epoch: 0,
                title: "并行核对旧构建残留".into(),
                status: "running".into(),
                runtime_id: "claude_code".into(),
                model_id: Some("claude-sonnet-4-6".into()),
                reasoning_effort: Some("medium".into()),
                duration_ms: Some(46_000),
                is_active: true,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "sib-3".into(),
                session_id: "sess-sib-3".into(),
                follow_up_epoch: 0,
                title: "初轮磁盘容量采样".into(),
                status: "completed".into(),
                runtime_id: "peer".into(),
                model_id: Some("claude-sonnet-4-6".into()),
                duration_ms: Some(92_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
            WorkerThreadSummary {
                run_id: "sib-4".into(),
                session_id: "sess-sib-4".into(),
                follow_up_epoch: 0,
                title: "历史权限对照检查".into(),
                status: "failed".into(),
                runtime_id: "antigravity_acp".into(),
                duration_ms: Some(19_000),
                is_active: false,
                is_read_only: true,
                ..Default::default()
            },
        ];
        d.activities = crate::rpc::decode_matter_events(
            serde_json::from_value(serde_json::json!({"ok":true,"events":[
                {"seq":1,"kind":"matter_created","authorRole":"bot","body":"创建了此任务","createdAt":"2026-12-23T03:50:00Z"}
            ]}))
            .unwrap(),
        );
    }
    if let Some(conv) = s.conversations.get_mut(&ws) {
        conv.messages = crate::rpc::decode_read_conversation(
            serde_json::from_value(serde_json::json!({"ok":true,"messages":[
                {"id":"ask","role":"user","content":"帮我核对开发缓存和临时目录的占用，先不要删除文件。"},
                {"id":"active","kind":"agent_reply","content":"已完成只读核对，整理出三处旧构建目录，未删除任何文件。"}
            ]}))
            .unwrap(),
        )
        .messages
        .into();
    }
}

fn prepare_r45_matter_wide_expanded(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    prepare_r44_matter_threads_and_sidebar(s, dir);
    if let Some(d) = s.matter_details.get_mut("r28") {
        d.number = 76;
        d.title = "查清设置入口比同排控件偏高的原因".into();
        d.goal =
            "定位底栏「设置」按钮与右侧图标中心线错位 8pt 的根因，并核对受影响的共享按钮组件。"
                .into();
        d.done_means = vec![
            "确认 button.rs 默认对齐属性导致垂直偏移".into(),
            "修复后设置、统计、手机图标中心线差 <= 1pt".into(),
            "宽屏任务书无英文 deliveryContract 协议样板".into(),
        ];
        d.criterion_status = vec!["met".into(), "met".into(), "met".into()];
        d.status = "awaiting_outcome".into();
        d.spec_markdown = concat!(
            "deliveryContract: \"research_report\"\n",
            "Write report.md in clear, concise Markdown. Summarize the scope, objective actions/evidence observed, key findings or results, and any uncovered gaps directly in natural Markdown (do not append a JSON manifest block). For in-place general, ops, or research tasks: complete the requested work directly in the workspace without creating unnecessary git commits. Only when running in an isolated managed git worktree with code changes should you commit cleanly using the host-managed commit_task_changes tool when available (avoid raw git add/commit in sandboxed shells; zero commits is valid when no code change is needed).\n\n",
            "# 查清设置入口比同排控件偏高的原因\n\n",
            "定位底栏「设置」按钮与右侧图标中心线错位 8pt 的根因，并核对受影响的共享按钮组件。\n\n",
            "### 排查范围\n",
            "- 核查 `apps/desktop-nsh/src/ui/controls/button.rs` 默认 `.self_start()` 对 `flex_row().items_center()` 的影响\n",
            "- 核查 `sidebar_tools.rs` 44pt 底栏中全部 4 个控件的垂直中心线\n",
            "- 核查宽屏任务书左列文档卡片与右列动态栏的 48pt 共享顶栏对齐",
        ).into();
        // Ensure zero active run count & zero stop button on awaiting_outcome (#76).
        for w in &mut d.worker_runs {
            if w.run_id == "w-run-1" {
                w.status = "awaiting_outcome".into();
                w.is_active = false;
                w.title = "排查底栏设置按钮对齐偏移".into();
            }
        }
    }
    if let Some(bot) = s.bots.first_mut() {
        bot.active_workers = vec![peer_contract::common::ActiveWorkerRow {
            run_id: "w-q1".into(),
            session_id: "sess-q1".into(),
            follow_up_epoch: 0,
            matter_id: Some("m-77".into()),
            matter_seq: Some(77),
            title: "等待只读并发槽释放".into(),
            status: "queued".into(),
            runtime_id: "claude_code".into(),
            model_id: Some("claude-sonnet-4-6".into()),
            started_at: Some("2026-12-24T06:55:35Z".into()),
            elapsed_sec: 145,
            is_standalone: false,
            ..Default::default()
        }];
        bot.state.running = 1;
    }
}

fn prepare_r45_settled_decision_chronological(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    prepare_r44_matter_threads_and_sidebar(s, dir);
    let ws = s.bots[0].workspace_id.clone();
    s.bots[0].preview = "已拍板回执已归入历史位置".into();
    if let Some(conv) = s.conversations.get_mut(&ws) {
        conv.messages = crate::rpc::decode_read_conversation(
            serde_json::from_value(serde_json::json!({"ok":true,"messages":[
                {"id":"m1","role":"user","createdAt":"2026-12-24T08:40:00Z","content":"先排查一下子 Worker 执行页为什么读不到历史消息。"},
                {"id":"m2","role":"assistant","kind":"agent_reply","createdAt":"2026-12-24T08:42:00Z","content":"已定位到 `peer-contract` 的 4 处强类型收窄点，准备合并修复并补测试。"},
                {"id":"m3","role":"user","createdAt":"2026-12-24T08:48:00Z","content":"好的，同时确认一下宽屏任务书顶栏是否已经与左侧栏 48pt 对齐。"},
                {"id":"m4","role":"assistant","kind":"agent_reply","createdAt":"2026-12-24T08:49:00Z","content":"已确认：宽屏与窄栏共享同一条 48pt 顶栏，旧的「已拍板」卡片也已自然留在 16:44 历史轮次中。"}
            ]}))
            .unwrap(),
        )
        .messages
        .into();
        conv.decisions = vec![crate::rpc::DecisionGateCardModel {
            binding: "b-settled-71".into(),
            number: 71,
            created_at: "2026-12-24T08:43:30Z".into(),
            source_turn: None,
            gate_id: "gate-71".into(),
            matter_id: "m-71".into(),
            question_id: "q-71".into(),
            prompt: "隔离分支合入策略".into(),
            context_md: None,
            options: vec![],
            allow_free_text: false,
            status: crate::rpc::DecisionGateStatus::Answered,
            selected_option_id: Some("keep".into()),
            rejected: false,
            answered_summary: Some("保持隔离，待测试全绿后统一合并".into()),
            answered_time: Some("2026-12-24T08:44:00Z".into()),
        }];
        conv.needs_you_banner = None;
    }
    if let Some(d) = s.matter_details.get_mut("r28") {
        d.worker_runs.iter_mut().for_each(|w| {
            if w.run_id == "w-run-1" {
                w.status = "awaiting_outcome".into();
                w.is_active = false;
            }
        });
    }
}

/// Realistic staged `UsageSnapshot` JSON for `r45-native-settings-usage*` captures.
/// Flows through the real `serde_json::from_value::<UsageSnapshot>` -> `project()` ->
/// deduplication -> `daily_activity_chart_view` -> `activity_heatmap_view` pipeline.
pub(crate) fn r45_usage_activity_fixture(window: Option<&str>) -> serde_json::Value {
    use serde_json::json;
    let is_16w = window == Some("16w");
    let end = chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
    let mut trend = Vec::new();
    if is_16w {
        let start = end - chrono::Duration::days(108);
        let mut day = start;
        let mut idx = 0u64;
        while day <= end {
            // Deterministic varied activity spanning levels 0..=4 across Sep-Dec.
            let h = (idx * 37 + 11) % 17;
            let (calls, tokens, cost_usd) = if h < 4 {
                (0u64, 0u64, 0.0)
            } else if h < 8 {
                (
                    3 + (idx % 4),
                    2_400_000 + (idx % 3) * 800_000,
                    1.4 + (idx % 3) as f64 * 0.5,
                )
            } else if h < 12 {
                (
                    11 + (idx % 6),
                    11_000_000 + (idx % 4) * 2_100_000,
                    6.8 + (idx % 4) as f64 * 1.1,
                )
            } else if h < 15 {
                (
                    22 + (idx % 7),
                    24_000_000 + (idx % 5) * 3_200_000,
                    16.5 + (idx % 3) as f64 * 2.4,
                )
            } else {
                (
                    36 + (idx % 9),
                    44_000_000 + (idx % 4) * 5_000_000,
                    34.2 + (idx % 3) as f64 * 4.5,
                )
            };
            if calls > 0 {
                trend.push(json!({
                    "date": day.to_string(),
                    "totalTokens": tokens,
                    "providerRequestCount": calls,
                    "cacheReadTokens": (tokens * 66) / 100,
                    "inputTokens": (tokens * 28) / 100,
                    "costByCurrency": {"USD": cost_usd}
                }));
            }
            day += chrono::Duration::days(1);
            idx += 1;
        }
    } else {
        for (date, calls, tokens, cost_usd) in [
            ("2026-12-21", 28u64, 24_600_000u64, 18.40),
            ("2026-12-22", 42u64, 38_200_000u64, 29.85),
            ("2026-12-23", 61u64, 51_400_000u64, 44.12),
            ("2026-12-24", 35u64, 24_900_000u64, 22.05),
        ] {
            trend.push(json!({
                "date": date,
                "totalTokens": tokens,
                "providerRequestCount": calls,
                "cacheReadTokens": (tokens * 66) / 100,
                "inputTokens": (tokens * 28) / 100,
                "costByCurrency": {"USD": cost_usd}
            }));
        }
    }
    json!({
        "activity": {
            "interval": "day",
            "totals": {
                "totalTokens": 139_100_000u64,
                "inputTokens": 40_100_000u64,
                "cacheReadTokens": 92_400_000u64,
                "providerRequestCount": 166u64,
                "costByCurrency": {"USD": 114.42}
            },
            "byModel": [
                {"key": "gemini-4-neon", "groupId": "grp-gemini", "totalTokens": 76_900_000u64, "costByCurrency": {"USD": 20.74}},
                {"key": "gpt-6.3-astra", "groupId": "grp-codex", "totalTokens": 46_200_000u64, "costByCurrency": {"USD": 60.84}},
                {"key": "gpt-6.3-astra", "groupId": "grp-openai", "totalTokens": 7_400_000u64, "costByCurrency": {"USD": 26.31}},
                {"key": "GPT-6.3-Astra", "groupId": "grp-relay", "totalTokens": 6_000_000u64, "costByCurrency": {"USD": 6.41}},
                {"key": "deepseek-v4.1-flash", "groupId": "grp-ds", "totalTokens": 2_600_000u64, "costByCurrency": {"USD": 0.12}}
            ],
            "byRuntime": [
                {"key": "codex", "totalTokens": 76_900_000u64, "costByCurrency": {"USD": 20.74}},
                {"key": "claude_code", "totalTokens": 59_600_000u64, "costByCurrency": {"USD": 93.56}},
                {"key": "peer", "totalTokens": 2_600_000u64, "costByCurrency": {"USD": 0.12}}
            ],
            "trend": trend
        }
    })
}

fn prepare_r45e_first_run_onboarding(s: &mut crate::state::RuntimeSnapshot) {
    use crate::rpc::{
        RemoteAccessState, RuntimeDirectoryEntry, RuntimeDirectoryState, settings::InstallGuide,
    };
    use crate::state::OnboardingDiscoveryState;
    use peer_contract::responses::{DiscoveredLocalProject, LocalOllamaModel, LocalOllamaProbe};

    s.ready = true;
    s.locale = "zh-CN".into();
    s.onboarding_reentry = false;
    s.onboarding_return_mode = ShellViewMode::Main;
    s.active_view_mode = ShellViewMode::Onboarding;
    s.settings_state.onboarding_completed = None;
    s.settings_state.sync_runtime_quotas = true;

    let mut guides = std::collections::BTreeMap::new();
    guides.insert(
        "claude_code".into(),
        InstallGuide {
            login_hint: Some("claude auth login".into()),
            command: Some("npm install -g @anthropic-ai/claude-code".into()),
            ..Default::default()
        },
    );
    guides.insert(
        "antigravity_acp".into(),
        InstallGuide {
            login_hint: Some("agy login".into()),
            command: Some("agy login".into()),
            ..Default::default()
        },
    );

    s.runtime_directory = RuntimeDirectoryState {
        revision: 7,
        entries: vec![
            RuntimeDirectoryEntry {
                instance_id: "codex-default".into(),
                kind: "codex".into(),
                acp_product_id: Some("codex".into()),
                display_name: "Codex".into(),
                version_label: "v0.42.0".into(),
                status_label: "ChatGPT Pro 订阅已就绪".into(),
                admitted: true,
                is_default: true,
                probe_state: "ready".into(),
                ..Default::default()
            },
            RuntimeDirectoryEntry {
                instance_id: "claude-default".into(),
                kind: "claude_code".into(),
                acp_product_id: Some("claude_code".into()),
                display_name: "Claude Code".into(),
                version_label: "v2.0.14".into(),
                status_label: "等待本机授权登录".into(),
                admitted: false,
                probe_state: "auth_required".into(),
                command_preview: Some("claude auth login".into()),
                ..Default::default()
            },
            RuntimeDirectoryEntry {
                instance_id: "agy-default".into(),
                kind: "antigravity_acp".into(),
                acp_product_id: Some("antigravity_acp".into()),
                display_name: "Antigravity / Gemini CLI".into(),
                version_label: "v1.6.4".into(),
                status_label: "待完成账号登录".into(),
                admitted: false,
                probe_state: "auth_required".into(),
                command_preview: Some("agy login".into()),
                ..Default::default()
            },
            RuntimeDirectoryEntry {
                instance_id: "peer-builtin".into(),
                kind: "peer".into(),
                display_name: "Peer Core".into(),
                is_builtin: true,
                admitted: false,
                ..Default::default()
            },
            RuntimeDirectoryEntry {
                instance_id: "opencode-local".into(),
                kind: "opencode".into(),
                acp_product_id: Some("opencode".into()),
                display_name: "OpenCode".into(),
                status_label: "未配置".into(),
                probe_state: "missing".into(),
                cli_missing: true,
                ..Default::default()
            },
            RuntimeDirectoryEntry {
                instance_id: "cursor-local".into(),
                kind: "cursor_agent".into(),
                acp_product_id: Some("cursor_agent".into()),
                display_name: "Cursor Agent".into(),
                status_label: "未配置".into(),
                probe_state: "missing".into(),
                cli_missing: true,
                ..Default::default()
            },
        ],
        guides,
        ..Default::default()
    };

    s.local_ollama = Some(LocalOllamaProbe {
        reachable: true,
        endpoint: "http://127.0.0.1:11434".into(),
        models: Some(vec![
            LocalOllamaModel {
                id: "qwen3:14b".into(),
                label: "qwen3:14b".into(),
                size_bytes: Some(9_000_000_000),
                parameter_size: Some("14B".into()),
            },
            LocalOllamaModel {
                id: "llama3.2:latest".into(),
                label: "llama3.2:latest".into(),
                size_bytes: Some(2_000_000_000),
                parameter_size: Some("3B".into()),
            },
        ]),
        error_code: None,
    });

    s.discovered_projects = OnboardingDiscoveryState {
        scanning: false,
        scanned: true,
        items: vec![
            DiscoveredLocalProject {
                path: "/Users/demo/Projects/Peer-Agent".into(),
                display_path: "~/Projects/Peer-Agent".into(),
                name: "Peer-Agent".into(),
                is_git_repo: true,
                sources: vec!["codex".into(), "git_root".into()],
                last_active_ms: Some(1_798_165_000_000),
            },
            DiscoveredLocalProject {
                path: "/Users/demo/Projects/Peer-Knowledge".into(),
                display_path: "~/Projects/Peer-Knowledge".into(),
                name: "Peer-Knowledge".into(),
                is_git_repo: true,
                sources: vec!["git_root".into()],
                last_active_ms: Some(1_798_160_000_000),
            },
            DiscoveredLocalProject {
                path: "/Users/demo/Code/studio-app".into(),
                display_path: "~/Code/studio-app".into(),
                name: "studio-app".into(),
                is_git_repo: true,
                sources: vec!["claude".into(), "git_root".into()],
                last_active_ms: Some(1_798_155_000_000),
            },
        ],
        truncated: false,
        skipped_bound_count: 0,
        error: None,
    };

    s.remote_access = RemoteAccessState {
        enabled: false,
        unavailable: false,
        ..Default::default()
    };
}

#[test]
fn r46_paused_capture_pairs_missing_and_confirmed_cancellation_without_changing_tray() {
    use crate::rpc::DeliveryReceiptState::{Received, Stopped};
    let dir = tempfile::tempdir().unwrap();
    let bridge = RuntimeBridge::new_isolated();
    let mut scene = crate::state::RuntimeSnapshot::default();
    prepare_r46_paused_queue_after_stop(&mut scene, dir.path());
    let ws = scene.bots[1].workspace_id.clone();
    let logical = scene.conversations[&ws].logical_conversation_id.clone();
    assert!(!logical.is_empty());
    let key = crate::state::worker_queue::QueueTargetKey::main_chat(
        &ws,
        scene.bots[1].effective_conversation_id(),
    );
    bridge.update_snapshot(|s| *s = scene.clone());
    prepare_queues(&bridge, &scene, "r46-paused-queue-after-stop");
    let tray = bridge.worker_queues.get(&key);
    assert!(tray.is_paused() && tray.items.len() == 1 && tray.state_revision == 12);
    let before = bridge.presentation_snapshot();
    assert_eq!(
        before.conversations[&ws].messages[0].input_id.as_deref(),
        Some("r46-p-u1")
    );
    assert!(before.conversations[&ws].messages[1].reply_to.is_empty());
    assert_eq!(
        before.conversations[&ws].messages[0].delivery_state,
        Received
    );

    scene.projections.insert(
        ws.clone(),
        serde_json::from_value(json!({
            "schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":logical,
            "segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[
                {"inputId":"r46-p-u1","attemptId":"r46-attempt-1","state":"cancelled",
                 "version":1,"retryable":false,"actionIds":[]}],
            "rail":[],"actions":[],"tombstones":[],"resetRequired":false
        }))
        .unwrap(),
    );
    bridge.update_snapshot(|s| *s = scene);
    assert_eq!(
        bridge.presentation_snapshot().conversations[&ws].messages[0].delivery_state,
        Stopped
    );
    assert_eq!(bridge.worker_queues.get(&key), tray);
}
