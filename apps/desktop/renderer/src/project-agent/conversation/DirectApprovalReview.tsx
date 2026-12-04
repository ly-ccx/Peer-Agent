import type { BotAvatar as BotAvatarModel } from '@peer-agent/protocol';
import { BotAvatar } from '../BotAvatar';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useId, useState } from 'react';
import { PeerIcon } from '../../ui/icons';
import { directActionForCapability, directActionTitle } from '../state/botDirectSteps';
import '../styles/bot-direct-tools.css';

function readReview(raw: string) {
  try {
    const review: unknown = JSON.parse(raw);
    if (review && typeof review === 'object' && 'tool' in review && typeof review.tool === 'string') {
      const args = 'arguments' in review && review.arguments && typeof review.arguments === 'object'
        && !Array.isArray(review.arguments) ? Object.entries(review.arguments) : [];
      const field = (key: string) => {
        const value = (review as Record<string, unknown>)[key];
        return typeof value === 'string' ? value : '';
      };
      return { tool: review.tool, args: new Map<string, unknown>(args), risk: field('riskLevel'),
        reason: field('reason'), reasonCode: field('reasonCode'), targetPath: field('targetPath') };
    }
  } catch {
    // The disclosure retains the complete review supplied by the host.
  }
  return { tool: '', args: new Map<string, unknown>(), risk: '', reason: '', reasonCode: '', targetPath: '' };
}

export function browserApprovalReview(raw: string | undefined, capability: string | undefined) {
  if (!raw || !capability?.startsWith('local.browser.')) return null;
  try {
    const review = JSON.parse(raw);
    const related = !!review.approvalScope?.browserOrigin;
    const origin = typeof review.arguments?.origin === 'string' ? new URL(review.arguments.origin) : null;
    const selection = review.approvalScope?.arguments?.userSelection;
    return {
      selection: selection && typeof selection.targetKind === 'string' ? {
        kind: selection.targetKind as string,
        external: selection.profileCategory === 'external',
        target: String(selection.targetId ?? selection.profile?.name ?? ''),
        origin: String(selection.origin ?? ''),
        bot: String(selection.ownerBotId ?? ''),
        conversation: String(selection.conversationId ?? ''),
        ttl: Number(selection.ttlSeconds) || 0,
        generation: Number(selection.connectionGeneration) || 0,
      } : undefined,
      action: typeof review.arguments?.action === 'string' ? review.arguments.action as string : '',
      related,
      origin: origin && ['https:', 'http:'].includes(origin.protocol) ? origin.origin : '',
      upload: capability === 'local.browser.transfer' && review.arguments?.action === 'upload' && !related,
    };
  } catch {
    return null;
  }
}

function humanReview(capability: string, raw: string, i18n: I18nRuntime) {
  const action = directActionForCapability(capability);
  const { tool, args, risk, reason, reasonCode, targetPath } = readReview(raw);
  const text = (key: string) => {
    const value = args.get(key);
    return typeof value === 'string' ? value : '';
  };
  const path = targetPath || text('path');
  const command = text('command');
  const target = path || command.split('\n', 1)[0] || text('url') || text('query') || text('taskId') || tool;
  const lines: string[] = [];
  if (path) lines.push(i18n.t('projectAgent.direct.path', { value: path }));
  if (action === 'write_file') {
    lines.push(i18n.t('projectAgent.direct.writePreview', { value: text('content') }));
  } else if (action === 'edit_file') {
    lines.push(i18n.t('projectAgent.direct.editBefore', { value: text('old_string') }),
      i18n.t('projectAgent.direct.editAfter', { value: text('new_string') }));
  } else if (action === 'run_command') {
    const directory = text('cwd');
    lines.push(i18n.t('projectAgent.direct.command', { value: command }),
      i18n.t('projectAgent.direct.directory', { value: directory ? `\n${directory}` : i18n.t('projectAgent.direct.defaultDirectory') }));
  } else if (action === 'web_fetch' || action === 'web_search') {
    if (target) lines.push(i18n.t('projectAgent.direct.target', { value: target }));
  } else {
    if (tool) lines.push(i18n.t('projectAgent.direct.tool', { value: tool }));
    for (const [key, value] of [...args].filter(([key]) => key !== 'path').slice(0, 4)) {
      lines.push(`${key} = ${typeof value === 'string' ? value : JSON.stringify(value)}`);
    }
  }
  return { action, target: target === capability ? '' : target, preview: lines.join('\n'), risk, reason, reasonCode };
}

export function DirectApprovalReview({ capability, raw, i18n, title, onceOnly }: {
  readonly capability: string; readonly raw: string; readonly i18n: I18nRuntime;
  readonly title?: string; readonly onceOnly?: boolean;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const { action, target, preview, risk, reason, reasonCode } = humanReview(capability, raw, i18n);
  const reasonText = reasonCode === 'approval_required_no_os_sandbox' ? i18n.t('projectAgent.direct.noOsSandbox')
    : reasonCode === 'hook_ask' ? i18n.t('projectAgent.direct.hookAsk')
    : reasonCode === 'ask_before_local' ? i18n.t('projectAgent.direct.askAccess') : reason;
  const browser = browserApprovalReview(raw, capability);
  const zh = i18n.locale.startsWith('zh');
  return <>
    <div className="bot-direct-approval-heading">
      <div className="bot-direct-approval-title">
        <span className="bot-direct-approval-dot" role="img" aria-label={i18n.t('projectAgent.direct.awaitingApproval')} />
        <strong>{title || directActionTitle(action, i18n)}</strong>
        {target ? <code className="bot-direct-target" title={target}>{target}</code> : null}
      </div>
      {capability ? <code className="bot-direct-capability">{capability}</code> : null}
    </div>
    {browser?.selection && <div className="ws-approval-scope">
      <strong>{browser.selection.kind}</strong> · {browser.selection.external ? (zh ? '外部 Chrome 配置' : 'External Chrome profile') : (zh ? '命名持久配置' : 'Named persistent profile')} · {browser.selection.origin} · <code>{browser.selection.target}</code>
      <p>Bot <code>{browser.selection.bot}</code> · {zh ? '会话' : 'Conversation'} <code>{browser.selection.conversation}</code></p>
      {browser.selection.ttl > 0 && <p>{zh ? '有效期' : 'Lifetime'} {browser.selection.ttl}s · {zh ? '连接代次' : 'Connection generation'} {browser.selection.generation}</p>}
    </div>}
    {browser?.action && ['local.browser.dialog', 'local.browser.transfer'].includes(capability)
      && <p className="ws-approval-scope">{zh ? '本次操作' : 'Requested action'} <code>{browser.action}</code></p>}
    {browser?.origin && <p className="ws-approval-scope">
      {browser.related ? (zh ? '额外来源' : 'Additional origin') : (zh ? '主来源' : 'Primary origin')}
      {' · '}<code>{browser.origin}</code>
    </p>}
    {preview ? <pre className="bot-direct-preview" tabIndex={0}>{preview}</pre> : null}
    {risk || reasonText || onceOnly ? <div className="bot-approval-facts">
      {risk ? <code className="bot-approval-risk">{i18n.t('projectAgent.direct.risk', { value: risk })}</code> : null}
      {reasonText ? <p>{reasonText}</p> : null}
      {onceOnly && reasonCode !== 'approval_required_no_os_sandbox'
        ? <p>{i18n.t('projectAgent.direct.onceOnlyReason')}</p> : null}
    </div> : null}
    <button className="bot-direct-raw-toggle" type="button" aria-controls={id} aria-expanded={open}
      onClick={() => setOpen(value => !value)}>
      <PeerIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      {i18n.t(open ? 'projectAgent.direct.hideRaw' : 'projectAgent.direct.showRaw')}
    </button>
    <pre id={id} className="bot-card-approval-review" hidden={!open} tabIndex={0}>{open ? raw : null}</pre>
  </>;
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
