//! Pure deterministic Zone 2 Single-Focus Slot arbitrator (`focusSlot.ts` 1:1).
//!
//! Strict mutual-exclusion priority order (ADR 163 / PR #771):
//! 1. `DecisionGate` (`需要你拍板` / pending decision gate)
//! 2. `FailureReceipt` (redacted failure receipt + one-click retry / rerun)
//! 3. `DeliveryReview` (accept delivery / merge worktree / resolve conflicts / dirty worktree / inspect diff)
//! 4. `ActiveRun` (in-progress child runs summary + high-priority Stop)
//! 5. `Finalization` (closing verification / blockers / two-step confirmed Force Close preserving blockers)
//! 6. `Settled` (compact settled/delivered bar when cleanly finished)
//!
//! Invariant: at most ONE focus hero card is ever emitted for Zone 2.

#![forbid(unsafe_code)]

use crate::rpc::{
    DecisionGateCardModel, DecisionGateStatus, FailureCardModel, MatterClosingBlocker,
    MatterDetailSnapshot, MatterPresentationPhase,
};
use crate::ui::i18n::Locale;

/// Delivery review sub-state determining primary CTA and guidance copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryReviewKind {
    Conflicts {
        conflict_files: Vec<String>,
    },
    DirtyWorktree {
        dirty_count: usize,
    },
    MergeReady {
        ahead_commits: usize,
        files_changed: usize,
        insertions: usize,
        deletions: usize,
    },
    CandidateAcceptance {
        summary: String,
        verified_count: u32,
        total_checks: u32,
    },
}

/// Exclusive Zone 2 Focus Card payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatterFocusSlot {
    /// Priority 1: Immediate user decision gate (`需要你拍板`).
    DecisionGate { gate: DecisionGateCardModel },
    /// Priority 2: Redacted failure receipt with one-click retry.
    FailureReceipt { failure: FailureCardModel },
    /// Priority 3: Delivery acceptance, worktree integration, or conflict resolution.
    DeliveryReview {
        kind: DeliveryReviewKind,
        title: String,
        detail: String,
        has_diff: bool,
    },
    /// Priority 4: Active parallel or single child run with high-priority Stop.
    ActiveRun {
        active_count: usize,
        done_count: usize,
        title: String,
        detail: String,
        primary_run_id: String,
        primary_session_id: String,
        elapsed_label: Option<String>,
    },
    /// Priority 5: Closing audit / blockers check / two-step confirmed Force Close.
    Finalization {
        title: String,
        detail: String,
        blockers: Vec<MatterClosingBlocker>,
        can_retry_finalization: bool,
        can_clean_close: bool,
    },
    /// Terminal calm strip once settled / delivered / force-closed.
    Settled {
        title: String,
        detail: String,
        preserved_blockers: Vec<MatterClosingBlocker>,
        can_reopen: bool,
    },
}

impl MatterFocusSlot {
    /// Numeric priority tier (`1..=5` for actionable hero cards, `6` for terminal strip).
    pub const fn priority_rank(&self) -> u8 {
        match self {
            Self::DecisionGate { .. } => 1,
            Self::FailureReceipt { .. } => 2,
            Self::DeliveryReview { .. } => 3,
            Self::ActiveRun { .. } => 4,
            Self::Finalization { .. } => 5,
            Self::Settled { .. } => 6,
        }
    }

    /// Returns 1 when an actionable focus hero card is rendered, 0 for terminal strip.
    pub const fn rendered_hero_card_count(&self) -> usize {
        match self {
            Self::Settled { .. } => 0,
            _ => 1,
        }
    }
}

/// Pure single-focus selector guaranteeing at most ONE hero card in Zone 2.
pub fn select_matter_focus_slot(detail: &MatterDetailSnapshot, locale: Locale) -> MatterFocusSlot {
    let zh = locale.is_zh();

    if detail.is_terminal() {
        let is_cancelled = detail.status == "cancelled" || detail.lifecycle_state == "cancelled";
        let title = if is_cancelled {
            if zh {
                "已结案（强制终止）"
            } else {
                "Closed (force-closed)"
            }
        } else if zh {
            "已验收交付"
        } else {
            "Delivered & accepted"
        }
        .to_owned();
        let detail_text = detail
            .cancel_reason
            .clone()
            .or_else(|| {
                detail
                    .presentation
                    .as_ref()
                    .and_then(|p| p.detail_line.as_ref())
                    .map(|d| d.pick(locale).to_owned())
            })
            .unwrap_or_else(|| {
                if zh {
                    "全部交付事实与证据引用已沉淀至档案区。"
                } else {
                    "Delivery facts and evidence refs are archived in the dossier."
                }
                .to_owned()
            });
        return MatterFocusSlot::Settled {
            title,
            detail: detail_text,
            preserved_blockers: detail.forced_close_blockers.clone(),
            can_reopen: detail.can_reopen,
        };
    }

    // ── Priority 1: DecisionGateCard (`需要你拍板`) ──
    if let Some(gate) = detail
        .open_gate
        .as_ref()
        .filter(|g| g.status == DecisionGateStatus::Open)
    {
        return MatterFocusSlot::DecisionGate { gate: gate.clone() };
    }

    // ── Priority 2: FailureReceiptCard (redacted diagnostics + one-click retry) ──
    if let Some(failure) = detail.failure_card.as_ref() {
        return MatterFocusSlot::FailureReceipt {
            failure: failure.clone(),
        };
    }
    let has_failed_phase = detail
        .presentation
        .as_ref()
        .is_some_and(|p| p.phase == MatterPresentationPhase::Failed)
        || detail.runs.iter().any(|r| r.is_failed() && !r.is_active());
    if has_failed_phase && let Some(failed_run) = detail.runs.iter().find(|r| r.is_failed()) {
        return MatterFocusSlot::FailureReceipt {
            failure: FailureCardModel {
                turn_id: failed_run.run_id.clone(),
                friendly_message: failed_run.failure_message.clone().unwrap_or_else(|| {
                    if zh {
                        "子执行现场未能完成，脱敏诊断已就绪，可一键重试。"
                    } else {
                        "Child execution failed. Redacted diagnostics are ready for retry."
                    }
                    .to_owned()
                }),
                stage_label: failed_run.role_label.clone(),
                cause_code: failed_run
                    .failure_code
                    .clone()
                    .unwrap_or_else(|| "EXECUTION_FAILED".to_owned()),
                diagnostic_id: failed_run
                    .diagnostic_id
                    .clone()
                    .unwrap_or_else(|| format!("diag-{}", failed_run.run_id)),
                duration_label: failed_run.elapsed_label.clone(),
                retryable: true,
            },
        };
    }

    // ── Priority 3: DeliveryReviewCard (conflicts / dirty / merge-ready / acceptance) ──
    let has_diff = detail
        .diff_summary
        .as_ref()
        .is_some_and(|d| d.files_changed > 0);

    if let Some(wt) = detail.worktree_facts.as_ref() {
        if wt.has_conflicts || !wt.conflict_files.is_empty() {
            let count = wt.conflict_files.len().max(1);
            return MatterFocusSlot::DeliveryReview {
                kind: DeliveryReviewKind::Conflicts {
                    conflict_files: wt.conflict_files.clone(),
                },
                title: if zh {
                    format!("合回工作树存在 {count} 处冲突待解决")
                } else {
                    format!("{count} merge conflict(s) require resolution")
                },
                detail: if zh {
                    "请先在工作台对比冲突文件，确认解决方案后继续合回目标分支。"
                } else {
                    "Review conflicting files in the Workbench Diff before completing integration."
                }
                .to_owned(),
                has_diff: true,
            };
        }
        if wt.total_dirty() > 0 {
            let dirty_count = wt.total_dirty();
            return MatterFocusSlot::DeliveryReview {
                kind: DeliveryReviewKind::DirtyWorktree { dirty_count },
                title: if zh {
                    format!("工作树有 {dirty_count} 处未提交改动")
                } else {
                    format!("Worktree has {dirty_count} uncommitted changes")
                },
                detail: if zh {
                    "请先查看未提交差异或补交提交，提交干净后即可合回目标分支。"
                } else {
                    "Inspect the uncommitted diff or commit changes before merging."
                }
                .to_owned(),
                has_diff: true,
            };
        }
        if wt.is_merge_ready() {
            let (files_changed, insertions, deletions) = detail
                .diff_summary
                .as_ref()
                .map(|d| (d.files_changed, d.insertions, d.deletions))
                .unwrap_or((0, 0, 0));
            return MatterFocusSlot::DeliveryReview {
                kind: DeliveryReviewKind::MergeReady {
                    ahead_commits: wt.ahead_commits,
                    files_changed,
                    insertions,
                    deletions,
                },
                title: if zh {
                    format!("候选交付就绪 · {} 笔提交待合回", wt.ahead_commits)
                } else {
                    format!("Delivery ready · {} commit(s) to merge", wt.ahead_commits)
                },
                detail: if zh {
                    "隔离工作树状态干净且核验已通过，可查看变更对比 后一键合回并验收。"
                } else {
                    "Isolated worktree is clean and verified. Inspect Diff or merge to accept."
                }
                .to_owned(),
                has_diff: has_diff || wt.ahead_commits > 0,
            };
        }
    }

    if let Some(del) = detail
        .delivery
        .as_ref()
        .filter(|d| !d.accepted && d.status != "rejected")
    {
        return MatterFocusSlot::DeliveryReview {
            kind: DeliveryReviewKind::CandidateAcceptance {
                summary: del.summary.clone(),
                verified_count: del.verified_count,
                total_checks: del.total_checks,
            },
            title: if zh {
                "候选交付等待验收签收".to_owned()
            } else {
                "Candidate delivery awaits acceptance".to_owned()
            },
            detail: del.summary.clone(),
            has_diff,
        };
    }

    // ── Priority 4: ActiveRunCard (in-progress child runs + high-priority Stop) ──
    let active_runs = detail.active_runs();
    if !active_runs.is_empty() {
        let primary = active_runs[0];
        let active_count = active_runs.len();
        let done_count = detail.runs.len().saturating_sub(active_count);
        let title = if active_count >= 2 {
            if zh {
                format!("{active_count} 个并行执行现场推进中")
            } else {
                format!("{active_count} parallel runs in progress")
            }
        } else if zh {
            format!("正在执行 · {}", primary.role_label)
        } else {
            format!("Running · {}", primary.role_label)
        };
        let detail_line = if !primary.summary.trim().is_empty() {
            primary.summary.clone()
        } else if zh {
            "隔离执行现场正在推进任务书，完成后自动生成交付摘要与验证回执。".to_owned()
        } else {
            "Isolated run is progressing and will emit a verified delivery summary.".to_owned()
        };
        return MatterFocusSlot::ActiveRun {
            active_count,
            done_count,
            title,
            detail: detail_line,
            primary_run_id: primary.route_key(&detail.workspace_id),
            primary_session_id: primary.session_id.clone(),
            elapsed_label: primary.elapsed_label.clone(),
        };
    }

    // ── Priority 5: FinalizationCard (closing checks / blockers / two-step Force Close) ──
    let blockers = detail.closing_blockers.clone();
    if !detail.close_preview_verified && blockers.is_empty() && !detail.finalization_retryable {
        return MatterFocusSlot::Finalization {
            title: if zh {
                "待核查验收条件"
            } else {
                "Closing check pending"
            }
            .into(),
            detail: if zh {
                "尚未取得核查结果，请在连接恢复后重新打开任务书。"
            } else {
                "Reopen the matter once connected to check its requirements."
            }
            .into(),
            blockers,
            can_retry_finalization: false,
            can_clean_close: false,
        };
    }
    let can_clean_close = blockers.is_empty();
    let title = if detail.finalization_retryable {
        if zh {
            "收尾核验中断 · 可原地重试".to_owned()
        } else {
            "Finalization interrupted · retry available".to_owned()
        }
    } else if !blockers.is_empty() {
        if zh {
            format!("结案核查 · 尚有 {} 项阻塞条件", blockers.len())
        } else {
            format!("Closing check · {} blocker(s) remain", blockers.len())
        }
    } else if zh {
        "结案核查就绪".to_owned()
    } else {
        "Ready for closing check".to_owned()
    };
    let detail_line = if !blockers.is_empty() {
        if zh {
            "如需跳过未完成条件，可通过二次确认强制结案并永久保留当时的阻塞项记录。".to_owned()
        } else {
            "Use two-step confirmed force close to preserve active blockers in the audit trail."
                .to_owned()
        }
    } else if zh {
        "所有验收与工作树核查条件均已满足，可直接结案归档。".to_owned()
    } else {
        "All closing requirements are satisfied; ready to settle and archive.".to_owned()
    };

    MatterFocusSlot::Finalization {
        title,
        detail: detail_line,
        blockers,
        can_retry_finalization: detail.finalization_retryable,
        can_clean_close,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{
        DecisionGateOption, MatterDeliveryCandidate, MatterRunItem, MatterWorktreeFacts,
    };

    fn full_populated_matter() -> MatterDetailSnapshot {
        MatterDetailSnapshot {
            workspace_id: "ws-1".to_owned(),
            matter_id: "m-1".to_owned(),
            number: 593,
            title: "Wave 3".to_owned(),
            status: "active".to_owned(),
            lifecycle_state: "working".to_owned(),
            revision: 3,
            brief_revision: 1,
            open_gate: Some(DecisionGateCardModel {
                gate_id: "gate-1".to_owned(),
                matter_id: "m-1".to_owned(),
                question_id: "q-1".to_owned(),
                prompt: "选择合回策略".to_owned(),
                context_md: None,
                options: vec![DecisionGateOption {
                    id: "opt-1".to_owned(),
                    label: "Squash 合回".to_owned(),
                    recommended: true,
                }],
                allow_free_text: true,
                status: DecisionGateStatus::Open,
                answered_summary: None,
                answered_time: None,
            }),
            failure_card: Some(FailureCardModel {
                turn_id: "run-fail".to_owned(),
                friendly_message: "上游模型超时".to_owned(),
                stage_label: "verify".to_owned(),
                cause_code: "TIMEOUT".to_owned(),
                diagnostic_id: "diag-99".to_owned(),
                duration_label: Some("3s".to_owned()),
                retryable: true,
            }),
            worktree_facts: Some(MatterWorktreeFacts {
                ahead_commits: 2,
                ..MatterWorktreeFacts::default()
            }),
            delivery: Some(MatterDeliveryCandidate {
                status: "ready".to_owned(),
                summary: "交付已完成".to_owned(),
                verified_count: 4,
                total_checks: 4,
                ..MatterDeliveryCandidate::default()
            }),
            runs: vec![MatterRunItem {
                run_id: "run-1".to_owned(),
                session_id: "sess-1".to_owned(),
                role_label: "实现核心 DiffView".to_owned(),
                executor_kind: "codex".to_owned(),
                state: "running".to_owned(),
                ..MatterRunItem::default()
            }],
            closing_blockers: vec![MatterClosingBlocker::MissingAcceptance],
            ..MatterDetailSnapshot::default()
        }
    }

    #[test]
    fn focus_slot_strictly_enforces_five_tier_mutual_exclusion_priority() {
        let mut m = full_populated_matter();

        // 1. DecisionGate beats Failure, Delivery, ActiveRun, and Finalization
        let s1 = select_matter_focus_slot(&m, Locale::ZhCn);
        assert_eq!(s1.priority_rank(), 1);
        assert_eq!(s1.rendered_hero_card_count(), 1);
        assert!(matches!(s1, MatterFocusSlot::DecisionGate { .. }));

        // 2. Removing open gate -> FailureReceipt wins
        m.open_gate = None;
        let s2 = select_matter_focus_slot(&m, Locale::ZhCn);
        assert_eq!(s2.priority_rank(), 2);
        assert_eq!(s2.rendered_hero_card_count(), 1);
        assert!(matches!(s2, MatterFocusSlot::FailureReceipt { .. }));

        // 3. Removing failure -> DeliveryReview wins
        m.failure_card = None;
        let s3 = select_matter_focus_slot(&m, Locale::ZhCn);
        assert_eq!(s3.priority_rank(), 3);
        assert_eq!(s3.rendered_hero_card_count(), 1);
        assert!(matches!(s3, MatterFocusSlot::DeliveryReview { .. }));

        // 4. Removing delivery & worktree readiness -> ActiveRun wins
        m.worktree_facts = None;
        m.delivery = None;
        let s4 = select_matter_focus_slot(&m, Locale::ZhCn);
        assert_eq!(s4.priority_rank(), 4);
        assert_eq!(s4.rendered_hero_card_count(), 1);
        assert!(matches!(s4, MatterFocusSlot::ActiveRun { .. }));

        // 5. Completing runs -> Finalization wins
        m.runs[0].state = "done".to_owned();
        let s5 = select_matter_focus_slot(&m, Locale::ZhCn);
        assert_eq!(s5.priority_rank(), 5);
        assert_eq!(s5.rendered_hero_card_count(), 1);
        assert!(matches!(s5, MatterFocusSlot::Finalization { .. }));

        // 6. Settled / cancelled -> terminal calm strip (0 hero cards)
        m.status = "cancelled".to_owned();
        m.forced_close_blockers = vec![MatterClosingBlocker::DirtyWorktree];
        let s6 = select_matter_focus_slot(&m, Locale::ZhCn);
        assert_eq!(s6.priority_rank(), 6);
        assert_eq!(s6.rendered_hero_card_count(), 0);
        assert!(matches!(
            s6,
            MatterFocusSlot::Settled {
                preserved_blockers,
                ..
            } if preserved_blockers == vec![MatterClosingBlocker::DirtyWorktree]
        ));
    }
}
