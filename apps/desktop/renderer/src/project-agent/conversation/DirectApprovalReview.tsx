import type { BotAvatar as BotAvatarModel } from '@peer-agent/protocol';
import { BotAvatar } from '../BotAvatar';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useId, useState, type ReactNode } from 'react';
import { PeerIcon } from '../../ui/icons';
import { ApprovalCardHeading } from './ApprovalCardChrome';
import type { ApprovalPresentation } from './approvalPresentation';
import '../styles/bot-direct-tools.css';

export function browserApprovalNeedsFilePicker(raw: string | undefined, capability: string) {
  if (!raw || capability !== 'local.browser.transfer') return false;
  try {
    const review = JSON.parse(raw);
    if (typeof review.arguments?.origin === 'string') new URL(review.arguments.origin);
    return review.arguments?.action === 'upload' && !review.approvalScope?.browserOrigin;
  } catch {
    return false;
  }
}

export function DirectApprovalReview({ review, i18n, children }: {
  readonly review: ApprovalPresentation;
  readonly i18n: I18nRuntime;
  readonly children?: ReactNode;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const { target, prefix, action, metadata, parameters } = review;
  return <div className="approval-card-main">
    <ApprovalCardHeading {...review} control={parameters && (
      <button className="approval-card-disclosure" type="button" aria-controls={id} aria-expanded={open}
        onClick={() => setOpen(value => !value)}>
        {i18n.locale.startsWith('zh') ? '参数' : 'Parameters'}
        <PeerIcon name={open ? 'chevronUp' : 'chevronDown'} size={12} />
      </button>
    )} />
    {(target || metadata.some(Boolean)) && <div className="approval-card-target">
      {(target || action) && <div className="approval-card-target-row">
        {target && <code className="approval-card-target-value">{prefix && <span>{prefix}</span>}{target}</code>}
        {action && <span className="approval-card-action-pill">{action}</span>}
      </div>}
      {metadata.some(Boolean) && <div className="approval-card-meta">{metadata.filter(Boolean).join(' · ')}</div>}
    </div>}
    {parameters && <pre id={id} className="approval-card-parameters" hidden={!open} tabIndex={0}>{open ? parameters : null}</pre>}
    {children}
  </div>;
}

export function projectCreationReview(raw: string | undefined) {
  if (!raw) return null;
  try {
    const scope = JSON.parse(raw)?.approvalScope;
    if (scope?.kind !== 'project_bot_creation' || !['bind', 'managed'].includes(scope.mode)
      || typeof scope.path !== 'string' || !scope.path || typeof scope.displayName !== 'string'
      || !scope.displayName || scope.localAccessLevel !== 'ask_before_local') return null;
    const avatar = scope.avatar;
    if (avatar?.kind !== 'generated' || typeof avatar.shape !== 'string' || typeof avatar.color !== 'string') return null;
    return { mode: scope.mode as 'bind' | 'managed', path: scope.path as string, displayName: scope.displayName as string,
      avatar: avatar as BotAvatarModel };
  } catch {
    return null;
  }
}

export function ProjectCreationReview({ review, status, workspaceId, i18n }: {
  readonly review: ReturnType<typeof projectCreationReview>;
  readonly workspaceId: string;
  readonly status: 'awaiting' | 'submitting' | 'creating' | 'approved' | 'denied' | 'cancelled' | 'expired';
  readonly i18n: I18nRuntime;
}) {
  const pathLabel = useId();
  return <>
    <div className="bot-direct-approval-heading" data-status={status}>
      <div className="bot-direct-approval-title">
        <span className="bot-direct-approval-dot" aria-hidden="true" />
        <strong>{i18n.t(review?.mode === 'managed' ? 'globalBot.create.managed' : 'globalBot.create.bind')}</strong>
      </div>
      <span className="bot-direct-creation-status" role="status">
        {i18n.t(status === 'awaiting' ? 'projectAgent.direct.awaitingApproval' : `globalBot.create.${status}`)}
      </span>
    </div>
    {review ? <>
      <div className="bot-direct-creation-path">
        <span id={pathLabel}>{i18n.t('globalBot.create.path')}</span>
        <code tabIndex={0} role="region" aria-labelledby={pathLabel}>{review.path}</code>
      </div>
      <div className="bot-direct-creation-preview">
        <BotAvatar avatar={review.avatar} label={review.displayName} workspaceId={workspaceId} />
        <div>
          <strong>{review.displayName}</strong>
          <p>{i18n.t('globalBot.create.access')}</p>
        </div>
      </div>
      <p className="bot-direct-creation-scope">{i18n.t('globalBot.create.scope')}</p>
    </> : <p>{i18n.t('globalBot.create.previewUnavailable')}</p>}
  </>;
}
