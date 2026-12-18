import { useEffect, useRef, useState, type Ref } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { AvailableAction, MatterRun } from '@peer-agent/protocol';
import { isImeKey } from '../../chat/state/compositionGuard';
import { PeerIcon } from '../../ui/icons';
import { DirectToolApprovalCards } from '../conversation/DirectToolApprovalCards';
import { DecisionGateView } from './DecisionGateCard';
import { formatAttentionFlagCopy, type MatterFocusSlot as FocusSlotModel } from './focusSlot';

export type MatterFocusSlotProps = {
  readonly slot: FocusSlotModel;
  readonly workspaceId: string;
  readonly matterId: string;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly host: string;
  readonly busy: boolean;
  readonly rerunQueued: boolean;
  readonly finalizing: boolean;
  readonly decisionEnabled: boolean;
  readonly decisionCardRef?: Ref<HTMLDivElement>;
  readonly onAction: (action: AvailableAction) => void;
  readonly onLegacyDecisionAnswer: (answer: { optionId: string } | { text: string }) => void;
  readonly onReconcileInspect: () => void;
  readonly onReconcileClose: () => void;
  readonly onOwnerConfirm: () => void;
  readonly onToggleRevision: () => void;
  readonly onRun: (run: MatterRun) => void;
  readonly onStopRun?: (run: MatterRun) => void;
  readonly onRerun: () => void;
  readonly onRetryFinalization?: () => void;
  readonly onOpenDiff: () => void;
  readonly onJumpMainChat?: () => void;
  readonly onReopen?: () => void;
};

export function MatterFocusSlot({
  slot,
  workspaceId,
  matterId,
  i18n,
  isZh,
  host,
  busy,
  rerunQueued,
  finalizing,
  decisionEnabled,
  decisionCardRef,
  onAction,
  onLegacyDecisionAnswer,
  onReconcileInspect,
  onReconcileClose,
  onOwnerConfirm,
  onToggleRevision,
  onRun,
  onStopRun,
  onRerun,
  onRetryFinalization,
  onOpenDiff,
  onJumpMainChat,
  onReopen,
}: MatterFocusSlotProps) {
  const locale: 'zh' | 'en' = isZh ? 'zh' : 'en';
  const [queueIndex, setQueueIndex] = useState(0);
  const [customReplyOpen, setCustomReplyOpen] = useState(false);
  const [customReplyText, setCustomReplyText] = useState('');
  const customInputRef = useRef<HTMLInputElement>(null);

  const queueLength = slot.kind === 'pending_queue' ? slot.items.length : 0;
  useEffect(() => {
    setQueueIndex(current => (queueLength === 0 ? 0 : Math.min(current, queueLength - 1)));
  }, [queueLength, matterId]);

  useEffect(() => {
    setCustomReplyOpen(false);
    setCustomReplyText('');
  }, [matterId, slot.kind]);

  if (slot.kind === 'none') return null;

  // =========================================================================
  // P1 · Single Focus Card with Optional Queue Stepper (1 / N)
  // =========================================================================
  if (slot.kind === 'pending_queue') {
    const safeIndex = Math.min(queueIndex, slot.items.length - 1);
    const active = slot.items[safeIndex];
    if (!active) return null;

    const stepper = slot.items.length > 1 ? (
      <div className="matter-queue-stepper" role="group" aria-label={isZh ? '切换待处理项' : 'Switch pending item'}>
        <button
          type="button"
          className="matter-stepper-btn"
          aria-label={isZh ? '上一项' : 'Previous item'}
          onClick={() => setQueueIndex(i => (i - 1 + slot.items.length) % slot.items.length)}
        >
          <PeerIcon name="chevronLeft" size={11} />
        </button>
        <span className="matter-stepper-num">{safeIndex + 1} / {slot.items.length}</span>
        <button
          type="button"
          className="matter-stepper-btn"
          aria-label={isZh ? '下一项' : 'Next item'}
          onClick={() => setQueueIndex(i => (i + 1) % slot.items.length)}
        >
          <PeerIcon name="chevronRight" size={11} />
        </button>
      </div>
    ) : null;

    if (active.kind === 'decision_gate') {
      return (
        <div
          className="matter-focus-gate-wrap"
          data-matter-focus-slot
          data-priority="P1"
          data-slot-kind="decision_gate"
        >
          <DecisionGateView
            surface="detail"
            i18n={i18n}
            reference={active.gate}
            initial={active.gate}
            enabled={decisionEnabled && !busy}
            reasonTag={active.reasonTag}
            headerRight={stepper}
          />
        </div>
      );
    }

    if (active.kind === 'legacy_decision') {
      const { decision } = active;
      const submitCustom = () => {
        const trimmed = customReplyText.trim();
        if (!trimmed || busy || !decisionEnabled) return;
        onLegacyDecisionAnswer({ text: trimmed });
        setCustomReplyText('');
        setCustomReplyOpen(false);
      };
      return (
        <section
          ref={decisionCardRef}
          tabIndex={-1}
          className="matter-focus-slot tone-warn"
          data-matter-focus-slot
          data-priority="P1"
          data-slot-kind="legacy_decision"
          data-matter-decision={decision.requestId}
          aria-label={isZh ? '需要你拍板' : 'Needs your decision'}
        >
          <div className="matter-focus-head">
            <span className="matter-focus-kicker">
              <PeerIcon name="info" size={13} />
              <span>{isZh ? '需要你拍板' : 'Needs your decision'}</span>
            </span>
            {stepper ?? (active.reasonTag ? <span className="matter-focus-tag">{active.reasonTag}</span> : null)}
          </div>
          {decision.context ? <p className="matter-focus-sub">{decision.context}</p> : null}
          {decision.question ? <p className="matter-focus-prompt">{decision.question}</p> : null}
          <div className="matter-decision-list">
            {decision.options.map(option => (
              <button
                key={option.id}
                type="button"
                className={`matter-decision-opt${option.recommended ? ' is-recommended' : ''}`}
                data-recommended={option.recommended ? 'true' : undefined}
                disabled={busy || !decisionEnabled}
                onClick={() => onLegacyDecisionAnswer({ optionId: option.id })}
              >
                <span className="matter-decision-opt-left">
                  <span className={`matter-opt-radio${option.recommended ? ' is-accent' : ''}`} aria-hidden="true">
                    {option.recommended ? <PeerIcon name="check" size={10} /> : null}
                  </span>
                  <span className="matter-decision-opt-copy">
                    <span>{option.label}</span>
                    {option.summary ? <small>{option.summary}</small> : null}
                  </span>
                </span>
                {option.recommended ? (
                  <span className="matter-rec-chip">{isZh ? '推荐' : 'Recommended'}</span>
                ) : null}
              </button>
            ))}
          </div>
          {decision.allowFreeText !== false ? (
            customReplyOpen ? (
              <div className="matter-custom-reply-box">
                <input
                  ref={customInputRef}
                  type="text"
                  className="matter-soft-input"
                  value={customReplyText}
                  maxLength={2000}
                  disabled={busy || !decisionEnabled}
                  aria-label={isZh ? '输入自定义指示' : 'Type your custom decision'}
                  placeholder={isZh ? '输入你的决定或补充要求…' : 'Type your decision or instructions…'}
                  onChange={e => setCustomReplyText(e.currentTarget.value)}
                  onKeyDown={e => {
                    if (e.key === 'Escape') {
                      setCustomReplyOpen(false);
                      return;
                    }
                    if (e.key !== 'Enter' || isImeKey(e.nativeEvent)) return;
                    e.preventDefault();
                    submitCustom();
                  }}
                />
                <button
                  type="button"
                  className="matter-btn-primary"
                  disabled={busy || !decisionEnabled || !customReplyText.trim()}
                  onClick={submitCustom}
                >
                  {isZh ? '提交' : 'Submit'}
                </button>
              </div>
            ) : (
              <button
                type="button"
                className="matter-custom-reply-trigger"
                disabled={busy || !decisionEnabled}
                onClick={() => {
                  setCustomReplyOpen(true);
                  requestAnimationFrame(() => customInputRef.current?.focus());
                }}
              >
                <PeerIcon name="pencil" size={12} />
                <span>{isZh ? '自定义指示…' : 'Custom instructions…'}</span>
              </button>
            )
          ) : null}
        </section>
      );
    }

    if (active.kind === 'approval') {
      return (
        <section
          className="matter-focus-slot tone-warn is-approval"
          data-matter-focus-slot
          data-priority="P1"
          data-slot-kind="approval"
          aria-label={isZh ? '待你审批' : 'Approval needed'}
        >
          <div className="matter-focus-head">
            <span className="matter-focus-kicker">
              <PeerIcon name="shieldAlert" size={13} />
              <span>{isZh ? '待你审批' : 'Approval needed'}</span>
            </span>
            {stepper}
          </div>
          {active.runOrigin ? (
            <button
              type="button"
              className="matter-focus-origin"
              onClick={() => onRun(active.runOrigin!.run)}
            >
              <PeerIcon name="terminal" size={12} />
              <span>{isZh ? `来自 ${active.runOrigin.label}` : `From ${active.runOrigin.label}`}</span>
              <PeerIcon name="chevronRight" size={11} />
            </button>
          ) : null}
          <div className="matter-focus-approval-host">
            <DirectToolApprovalCards
              workspaceId={workspaceId}
              conversationId={matterId}
              cards={[active.card]}
              i18n={i18n}
            />
          </div>
        </section>
      );
    }

    if (active.kind === 'reconcile') {
      return (
        <section
          className="matter-focus-slot tone-warn"
          data-matter-focus-slot
          data-priority="P1"
          data-slot-kind="reconcile"
          data-phase="effect_unknown"
          data-tone="warn"
          aria-label={isZh ? '执行结果待对账' : 'Execution needs reconciliation'}
        >
          <div className="matter-focus-head">
            <span className="matter-focus-kicker">
              <PeerIcon name="warning" size={13} />
              <span>{isZh ? '执行结果待对账' : 'Execution needs reconciliation'}</span>
            </span>
            {stepper ?? (active.unconfirmedStop && active.unconfirmedStopLabel ? (
              <span className="matter-focus-tag">{active.unconfirmedStopLabel}</span>
            ) : null)}
          </div>
          <p className="matter-focus-sub">{active.detailLine}</p>
          <div className="matter-focus-actions">
            <button
              type="button"
              className="matter-btn-primary"
              data-presentation-action="reconcile_unknown"
              disabled={busy}
              onClick={() => active.primaryAction ? onAction(active.primaryAction) : onReconcileInspect()}
            >
              {active.primaryAction?.label[locale] ?? (isZh ? '核对执行效果' : 'Reconcile effects')}
            </button>
            <button
              type="button"
              className="matter-btn-quiet"
              data-presentation-action="close_matter"
              disabled={busy}
              onClick={() => active.secondaryAction ? onAction(active.secondaryAction) : onReconcileClose()}
            >
              {active.secondaryAction?.label[locale] ?? (isZh ? '核对并关闭' : 'Reconcile & close')}
            </button>
          </div>
        </section>
      );
    }

    // owner_confirm
    return (
      <section
        className="matter-focus-slot tone-warn"
        data-matter-focus-slot
        data-priority="P1"
        data-slot-kind="owner_confirm"
        aria-label={i18n.t('projectAgent.matterDetail.ownerConfirmTitle', { host })}
      >
        <div className="matter-focus-head">
          <span className="matter-focus-kicker">
            <PeerIcon name="warning" size={13} />
            <span>{i18n.t('projectAgent.matterDetail.ownerConfirmTitle', { host })}</span>
          </span>
          {stepper}
        </div>
        <p className="matter-focus-sub">{active.detailLine}</p>
        <div className="matter-focus-actions">
          <button
            type="button"
            className="matter-btn-primary"
            data-matter-action="confirm"
            disabled={busy}
            onClick={onOwnerConfirm}
          >
            <PeerIcon name="check" size={12} />
            <span>{i18n.t('projectAgent.matterDetail.ownerConfirm')}</span>
          </button>
          <button
            type="button"
            className="matter-btn-quiet"
            disabled={busy}
            onClick={onToggleRevision}
          >
            {i18n.t('projectAgent.matterDetail.sendBack')}
          </button>
        </div>
      </section>
    );
  }

  // =========================================================================
  // P2 · Active Running / Settling / Reviewing
  // =========================================================================
  if (slot.kind === 'running') {
    return (
      <section
        className="matter-focus-slot tone-run"
        data-matter-focus-slot
        data-priority="P2"
        data-slot-kind="running"
        data-phase={slot.isFinalizing ? 'settling' : 'running'}
        data-tone="active"
        data-review-phase={slot.reviewPhase}
        data-active="true"
        role="status"
        aria-label={slot.title}
      >
        <div className="matter-focus-head">
          <span className="matter-focus-kicker">
            {slot.isReviewActive
              ? <span className="matter-review-pulse" aria-hidden="true" />
              : <PeerIcon name="loader" size={13} className="motion-spin" />}
            <span className={slot.isReviewActive ? 'matter-review-live' : undefined} data-live-source={slot.liveSource}>
              {slot.title}
            </span>
          </span>
          {slot.tag ? (
            <span className={`matter-focus-tag${slot.isReviewActive ? ' matter-review-elapsed' : ''}`}>
              {slot.tag}
            </span>
          ) : null}
        </div>
        {slot.detailLine ? <p className="matter-focus-sub">{slot.detailLine}</p> : null}
        {(slot.liveRun || (slot.isReviewActive && !slot.isFinalizing)) ? (
          <div className="matter-focus-actions">
            {slot.liveRun ? (
              <button
                type="button"
                className="matter-btn-primary"
                onClick={() => onRun(slot.liveRun!)}
              >
                <PeerIcon name="terminal" size={12} />
                <span>{isZh ? '查看实时现场' : 'View live run'}</span>
              </button>
            ) : null}
            {slot.canStop && slot.liveRun && onStopRun ? (
              <button
                type="button"
                className="matter-btn-quiet"
                disabled={busy}
                onClick={() => onStopRun(slot.liveRun!)}
              >
                <PeerIcon name="stop" size={11} />
                <span>{isZh ? '停止' : 'Stop'}</span>
              </button>
            ) : slot.isReviewActive && !slot.isFinalizing ? (
              <button
                type="button"
                className="matter-btn-quiet"
                disabled={busy}
                onClick={onToggleRevision}
              >
                {i18n.t('projectAgent.matterDetail.addRevision')}
              </button>
            ) : null}
          </div>
        ) : null}
      </section>
    );
  }

  // =========================================================================
  // P3 · Dirty Worktree (Zero disabled Merge button!)
  // =========================================================================
  if (slot.kind === 'dirty_worktree') {
    return (
      <section
        className="matter-focus-slot tone-warn"
        data-matter-focus-slot
        data-priority="P3"
        data-slot-kind="dirty_worktree"
        data-phase={slot.phase}
        data-tone="warn"
        aria-label={slot.title}
      >
        <div className="matter-focus-head">
          <span className="matter-focus-kicker">
            <PeerIcon name="warning" size={13} />
            <span>{slot.title}</span>
          </span>
          <span className="matter-focus-tag">{slot.tag}</span>
        </div>
        <p className="matter-focus-sub">{slot.detailLine}</p>
        <div className="matter-focus-actions">
          <button
            type="button"
            className="matter-btn-primary"
            data-presentation-action="inspect_dirty_worktree"
            disabled={busy}
            onClick={() => slot.primaryAction ? onAction(slot.primaryAction) : onOpenDiff()}
          >
            {slot.primaryAction?.label[locale] ?? (isZh ? '查看未提交差异' : 'Inspect uncommitted diff')}
          </button>
          {slot.secondaryAction ? (
            <button
              type="button"
              className="matter-btn-quiet"
              data-presentation-action="ask_worker_commit"
              disabled={busy}
              onClick={() => onAction(slot.secondaryAction!)}
            >
              {slot.secondaryAction.label[locale]}
            </button>
          ) : null}
          {slot.discardAction ? (
            <button
              type="button"
              className="matter-btn-ghost"
              data-presentation-action="discard_worktree"
              disabled={busy}
              title={slot.discardAction.label[locale]}
              onClick={() => onAction(slot.discardAction!)}
            >
              {isZh ? '丢弃' : 'Discard'}
            </button>
          ) : null}
        </div>
      </section>
    );
  }

  // =========================================================================
  // P3 · Clean Merge Ready
  // =========================================================================
  if (slot.kind === 'merge_ready') {
    return (
      <section
        className="matter-focus-slot tone-done"
        data-matter-focus-slot
        data-priority="P3"
        data-slot-kind="merge_ready"
        data-phase={slot.phase}
        data-tone="good"
        aria-label={slot.title}
      >
        <div className="matter-focus-head">
          <span className="matter-focus-kicker">
            <PeerIcon name="check" size={13} />
            <span>{slot.title}</span>
          </span>
          {slot.tag ? <span className="matter-focus-tag">{slot.tag}</span> : null}
        </div>
        <p className="matter-focus-sub">{slot.detailLine}</p>
        <div className="matter-focus-actions">
          <button
            type="button"
            className="matter-btn-primary"
            data-presentation-action="merge_worktree"
            disabled={busy}
            onClick={() => slot.primaryAction ? onAction(slot.primaryAction) : onOpenDiff()}
          >
            {slot.primaryAction?.label[locale] ?? (isZh ? '合回分支' : 'Merge branch')}
          </button>
          <button
            type="button"
            className="matter-btn-quiet"
            disabled={busy}
            onClick={onOpenDiff}
          >
            {isZh ? '查看改动' : 'View changes'}
          </button>
          {slot.discardAction ? (
            <button
              type="button"
              className="matter-btn-ghost"
              data-presentation-action="discard_worktree"
              disabled={busy}
              title={slot.discardAction.label[locale]}
              onClick={() => onAction(slot.discardAction!)}
            >
              {isZh ? '丢弃' : 'Discard'}
            </button>
          ) : null}
        </div>
      </section>
    );
  }

  // =========================================================================
  // P3 · Failed / Blocked / Waiting / Recoverable (Max 1 Primary + 1 Quiet)
  // =========================================================================
  if (slot.kind === 'action_needed') {
    const visibleFlags = slot.attentionFlags.filter(flag =>
      flag === 'zero_tool_execution' || flag === 'partial_execution_with_denials',
    );
    const toneAttr = slot.tone === 'err' ? 'danger' : slot.tone;
    return (
      <section
        className={`matter-focus-slot tone-${slot.tone}`}
        data-matter-focus-slot
        data-priority="P3"
        data-slot-kind="action_needed"
        data-phase={slot.phase}
        data-tone={toneAttr}
        data-review-phase={slot.reviewPhase}
        role={slot.reviewFailed ? 'alert' : undefined}
        aria-label={slot.title}
      >
        <div className="matter-focus-head">
          <span className="matter-focus-kicker">
            <PeerIcon name={slot.isWaiting ? 'clock' : 'warning'} size={13} />
            <span>{slot.title}</span>
          </span>
          {slot.tag ? <span className="matter-focus-tag">{slot.tag}</span> : null}
        </div>
        <p className="matter-focus-sub is-clamped">{slot.detailLine}</p>
        {visibleFlags.length > 0 ? (
          <ul className="matter-focus-flags">
            {visibleFlags.map(flag => (
              <li key={flag} data-attention-flag={flag}>
                <PeerIcon name="warning" size={12} />
                <span>{formatAttentionFlagCopy(flag, isZh)}</span>
              </li>
            ))}
          </ul>
        ) : null}
        {(slot.primaryAction || slot.secondaryAction || slot.fallbackPrimaryKind) ? (
          <div className="matter-focus-actions">
            {slot.primaryAction ? (
              <button
                type="button"
                className="matter-btn-primary"
                data-presentation-action={slot.primaryAction.kind}
                disabled={busy || (slot.primaryAction.kind === 'rerun_matter' && (rerunQueued || finalizing))}
                onClick={() => onAction(slot.primaryAction!)}
              >
                {slot.primaryAction.kind === 'rerun_matter' && rerunQueued
                  ? (isZh ? '已排队，等待启动…' : 'Queued, waiting to start…')
                  : slot.primaryAction.label[locale]}
              </button>
            ) : slot.fallbackPrimaryKind === 'retry_finalization' && onRetryFinalization ? (
              <button
                type="button"
                className="matter-btn-primary"
                data-matter-action="retry"
                disabled={busy || rerunQueued || finalizing}
                onClick={onRetryFinalization}
              >
                {isZh ? '重试收尾' : 'Retry follow-up'}
              </button>
            ) : slot.fallbackPrimaryKind === 'rerun' ? (
              <button
                type="button"
                className="matter-btn-primary"
                data-matter-action="rerun"
                disabled={busy || rerunQueued || finalizing}
                onClick={onRerun}
              >
                {rerunQueued
                  ? (isZh ? '已排队，等待启动…' : 'Queued, waiting to start…')
                  : i18n.t('projectAgent.matterFailure.runAgain')}
              </button>
            ) : null}
            {slot.secondaryAction ? (
              <button
                type="button"
                className="matter-btn-quiet"
                data-presentation-action={slot.secondaryAction.kind}
                disabled={busy}
                onClick={() => onAction(slot.secondaryAction!)}
              >
                {slot.secondaryAction.label[locale]}
              </button>
            ) : null}
          </div>
        ) : null}
      </section>
    );
  }

  // =========================================================================
  // P4 · Settled Strip (34px quiet bar, ZERO big action card, ZERO black CTA!)
  // =========================================================================
  if (slot.kind === 'settled_strip') {
    const toneAttr = slot.tone === 'done' ? 'good' : slot.tone;
    return (
      <div
        className={`matter-settled-strip tone-${slot.tone}`}
        data-matter-focus-slot
        data-priority="P4"
        data-slot-kind="settled_strip"
        data-phase={slot.phase}
        data-tone={toneAttr}
        role="status"
      >
        <span className="matter-settled-strip-left">
          <PeerIcon
            name={slot.tone === 'warn' ? 'warning' : slot.phase === 'done' || slot.tone === 'done' ? 'check' : 'info'}
            size={13}
          />
          <span>{slot.text}</span>
        </span>
        {slot.jumpToMainChat && onJumpMainChat ? (
          <button type="button" className="matter-quiet-link" onClick={onJumpMainChat}>
            <span>{isZh ? '定位主聊' : 'Jump to chat'}</span>
            <PeerIcon name="chevronRight" size={12} />
          </button>
        ) : slot.canReopen && onReopen ? (
          <button type="button" className="matter-quiet-link" disabled={busy} onClick={onReopen}>
            <span>{i18n.t('projectAgent.matterDetail.reopen')}</span>
          </button>
        ) : null}
      </div>
    );
  }

  // =========================================================================
  // P4 · Answered / Settled Gate Compact Strip
  // =========================================================================
  return (
    <div
      className="matter-focus-gate-wrap"
      data-matter-focus-slot
      data-priority="P4"
      data-slot-kind="answered_gate"
    >
      <DecisionGateView
        surface="detail"
        i18n={i18n}
        reference={slot.gate}
        initial={slot.gate}
        enabled={false}
      />
    </div>
  );
}
