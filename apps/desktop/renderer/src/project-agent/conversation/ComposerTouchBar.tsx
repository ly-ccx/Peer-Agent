import { memo, type MouseEventHandler } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterGit, VerificationV2 } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import type { DrawerSession } from '../state/drawerState';
import { canReverifySession, deterministicGateBlockedCode, formatDeterministicGateFact, formatDrawerSessionStatus, isAwaitingBotReport, isTaskStatusSpinning, isVerificationFailed } from '../state/drawerState';
import { canCancelTask } from '../state/botWorkState';

export interface TaskWorkspaceTouchBarProps {
  readonly kind: 'task';
  readonly reportCompleted?: boolean;
  readonly parentActive?: boolean;
  readonly session: DrawerSession;
  readonly verificationV2?: VerificationV2;
  readonly matterGit?: MatterGit | null;
  readonly hasPendingApproval: boolean;
  readonly verifyBusy?: boolean;
  readonly cancelBusy?: boolean;
  readonly i18n: I18nRuntime;
  readonly onVerify?: () => void;
  readonly onCancel?: MouseEventHandler<HTMLButtonElement>;
  readonly onCiteToBot?: () => void;
  readonly onRerunDraft?: () => void;
}

export type ComposerTouchBarProps = TaskWorkspaceTouchBarProps;

export const ComposerTouchBar = memo(function ComposerTouchBar(props: ComposerTouchBarProps) {
  const isZh = props.i18n.locale.startsWith('zh');
  const { session, hasPendingApproval, i18n } = props;
  const followUp = session.followUp;
  const v2 = props.verificationV2 ?? session.verificationV2;
  const blockedCode = deterministicGateBlockedCode(v2, props.matterGit);
  const gateBlocked = Boolean(blockedCode);
  const reported = props.reportCompleted && isAwaitingBotReport(session) && !gateBlocked;
  const ended = reported || (followUp ? !followUp.inCurrentList : ['accepted', 'cancelled', 'superseded', 'paused', 'failed'].includes(session.status));
  const verifyFailed = isVerificationFailed(session) || gateBlocked;
  const awaitingReport = isAwaitingBotReport(session) && !gateBlocked;
  const cancelable = !ended && (canCancelTask(session.status, session.cancelable) || session.status === 'stopping');
  const statusText = reported
    ? i18n.t('projectAgent.chat.work.reported')
    : blockedCode
      ? formatDeterministicGateFact(blockedCode, isZh)
      : formatDrawerSessionStatus(session, i18n, undefined, props.parentActive, v2, props.matterGit);
  const verifyAttempts = session.verification?.reviewAttempts.length ?? 0;
  const canReverify = canReverifySession(session, v2);
  const showFactActions = verifyFailed && !canReverify;

  const tone = hasPendingApproval || followUp?.owner === 'user' || (gateBlocked && blockedCode !== 'invalid_report')
    ? 'warn'
    : verifyFailed || session.status === 'failed'
      ? 'danger'
      : ended
        ? (reported || session.status === 'accepted' ? 'good' : 'muted')
        : 'azure';
  const spinning = !ended && tone === 'azure' && isTaskStatusSpinning(session);
  const cancelLabel = awaitingReport
    ? i18n.t(props.cancelBusy ? 'projectAgent.task.withdrawing' : 'projectAgent.task.withdraw')
    : i18n.t(props.cancelBusy ? 'projectAgent.task.stopping' : session.status === 'waiting_agent' ? 'projectAgent.task.cancel' : 'chat.thread.stop');
  const withdrawTitle = awaitingReport ? i18n.t('projectAgent.task.withdrawTitle') : undefined;

  return (
    <div className="bot-touchbar-strip" role="toolbar" aria-label={isZh ? '任务快捷栏' : 'Task Touch Bar'}>
      <div className="bot-tb-left">
        <div className="bot-tb-status is-static" title={statusText}>
          <span className="bot-tb-glyph" data-tone={tone} aria-hidden="true">
            <PeerIcon
              name={tone === 'good' ? 'check' : tone === 'warn' || tone === 'danger' ? 'warning' : spinning ? 'loader' : 'circle'}
              size={13}
              className={spinning ? 'motion-spin' : undefined}
            />
          </span>
          <span className="bot-tb-status-text">{statusText}</span>
        </div>
      </div>
      <div className="bot-tb-right">
        {hasPendingApproval ? null : canReverify && props.onVerify ? (
          <>
            {cancelable && props.onCancel ? (
              <button key="cancel-task" type="button" className="bot-tb-chip" disabled={props.cancelBusy} onClick={props.onCancel}>
                <PeerIcon name="close" size={12} />
                <span>{props.cancelBusy ? (isZh ? '正在关闭…' : 'Closing…') : (isZh ? '关闭任务' : 'Dismiss')}</span>
              </button>
            ) : null}
            <button type="button" className="bot-tb-chip is-cta" disabled={props.verifyBusy} onClick={props.onVerify}>
              <PeerIcon name="repeat" size={13} className={props.verifyBusy ? 'motion-spin' : undefined} />
              <span>
                {props.verifyBusy
                  ? (isZh ? '核验中…' : 'Verifying…')
                  : (isZh ? `重新核验 (${Math.min(verifyAttempts + 1, 3)}/3)` : `Re-verify (${Math.min(verifyAttempts + 1, 3)}/3)`)}
              </span>
            </button>
          </>
        ) : showFactActions ? (
          <>
            {cancelable && props.onCancel ? (
              <button key="cancel-task" type="button" className="bot-tb-chip" disabled={props.cancelBusy} onClick={props.onCancel}>
                <PeerIcon name="close" size={12} />
                <span>{props.cancelBusy ? (isZh ? '正在关闭…' : 'Closing…') : (isZh ? '关闭任务' : 'Dismiss')}</span>
              </button>
            ) : null}
            {props.onRerunDraft ? (
              <button type="button" className="bot-tb-chip is-cta" title={isZh ? '将在对话中生成草稿，待你发送' : 'Creates a chat draft for you to send'} onClick={props.onRerunDraft}>
                <PeerIcon name="repeat" size={13} />
                <span>{isZh ? '起草重跑请求' : 'Draft rerun request'}</span>
              </button>
            ) : null}
          </>
        ) : ended ? (
          <>
            {props.onCiteToBot ? (
              <button type="button" className="bot-tb-chip" onClick={props.onCiteToBot}>
                <span>@ {isZh ? '引用回对话' : 'Cite in chat'}</span>
              </button>
            ) : null}
            {props.onRerunDraft ? (
              <button type="button" className="bot-tb-chip is-cta" title={isZh ? '将在对话中生成草稿，待你发送' : 'Creates a chat draft for you to send'} onClick={props.onRerunDraft}>
                <PeerIcon name="repeat" size={13} />
                <span>{isZh ? '起草重跑请求' : 'Draft rerun request'}</span>
              </button>
            ) : null}
          </>
        ) : (
          <>
            {cancelable && props.onCancel ? (
              <button key="cancel-task" type="button" className="bot-tb-chip" disabled={props.cancelBusy} onClick={props.onCancel}
                title={withdrawTitle} aria-label={withdrawTitle ?? cancelLabel}>
                <PeerIcon name={awaitingReport ? 'close' : 'stop'} size={12} />
                <span>{cancelLabel}</span>
              </button>
            ) : null}
          </>
        )}
      </div>
    </div>
  );
});
