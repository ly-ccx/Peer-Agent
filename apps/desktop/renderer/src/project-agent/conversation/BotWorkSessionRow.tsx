import { useState } from 'react';
import type { MatterPresentationV1 } from '@peer-agent/protocol';
import { FrozenExecutorBadge } from '../ExecutorIcon';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { deterministicGateBlockedCode, formatDeterministicGateFact, formatDrawerSessionStatus } from '../state/drawerState';
import { isActiveMatterStatus, matterDisplayKey, matterPresentation, presentationPhaseToDisplay, type MatterDisplayState } from '../state/matterDisplayState';
import { canQuickCancelMatter } from '../matter/collaboration';
import { workPanelRelativeTime, type WorkPanelRow, type WorkPanelStatus } from '../state/botWorkPanelState';
import { formatDuration } from '../state/taskExecutionDuration';

const paths: Record<WorkPanelStatus, React.ReactNode> = {
  attention: <><path d="M8 5.2v3.2" /><circle cx="8" cy="10.8" r=".7" fill="currentColor" stroke="none" /></>,
  running: <path d="M8 2.5a5.5 5.5 0 0 1 0 11Z" fill="currentColor" stroke="none" />,
  review: null,
  verification_failed: <path d="m6 6 4 4m0-4-4 4" />,
  blocked: null,
  waiting: <path d="M8 4.8V8l2 1.4" />,
  idle: null,
  delivered: <path d="m5.6 8.2 1.6 1.6 3.3-3.5" />,
  failed: <path d="m6 6 4 4m0-4-4 4" />,
  cancelled: <path d="M5.5 8h5" />,
};

const sessionStatusKey: Record<WorkPanelStatus, TranslationKey> = {
  attention: 'projectAgent.workPanel.row.attention',
  running: 'projectAgent.workPanel.row.running',
  review: 'projectAgent.workPanel.matter.review',
  verification_failed: 'projectAgent.workPanel.matter.verificationFailed',
  blocked: 'projectAgent.workPanel.matter.blocked',
  waiting: 'projectAgent.workPanel.row.waiting',
  idle: 'projectAgent.workPanel.matter.idle',
  delivered: 'projectAgent.workPanel.row.delivered',
  failed: 'projectAgent.workPanel.row.failed',
  cancelled: 'projectAgent.workPanel.row.cancelled',
};

function matterState(status: WorkPanelStatus): MatterDisplayState {
  return status === 'failed' ? 'blocked' : status;
}

export function workPanelStatusKey(row: Pick<WorkPanelRow, 'status' | 'matterNumber'>): TranslationKey {
  return row.matterNumber !== undefined ? matterDisplayKey(matterState(row.status)) : sessionStatusKey[row.status];
}

function resolveRowDuration(
  row: WorkPanelRow,
  presentation: MatterPresentationV1 | undefined,
  active: boolean,
  now: number,
  locale: string,
): string | null {
  if (presentation?.phase === 'queued') {
    return null;
  }
  const session = row.session ?? (row.target.kind === 'matter' ? row.target.workSessions?.[0] : undefined);
  if (active) {
    const startIso = session?.startedAt ?? session?.spawnedAt;
    const startMs = startIso ? Date.parse(startIso) : Number.NaN;
    if (Number.isFinite(startMs) && now >= startMs) {
      return formatDuration(Math.max(1, now - startMs), locale);
    }
  }
  if (presentation?.durationMs && presentation.durationMs > 0) {
    return formatDuration(presentation.durationMs, locale);
  }
  const startMs = session?.startedAt ? Date.parse(session.startedAt) : Number.NaN;
  const endMs = session?.endedAt ? Date.parse(session.endedAt) : Number.NaN;
  if (Number.isFinite(startMs) && Number.isFinite(endMs) && endMs > startMs) {
    return formatDuration(endMs - startMs, locale);
  }
  return null;
}

export function BotWorkSessionRow({ row, now, selected, unread, absoluteTime = false, presentation, i18n, onOpen, onQuickCancel }: {
  row: WorkPanelRow;
  now: number;
  selected?: boolean;
  unread?: boolean;
  absoluteTime?: boolean;
  presentation?: MatterPresentationV1;
  i18n: I18nRuntime;
  onOpen: (row: WorkPanelRow) => void;
  onQuickCancel?: (row: WorkPanelRow) => Promise<boolean>;
}) {
  const isZh = Boolean(i18n.locale?.startsWith('zh'));
  const relative = workPanelRelativeTime(row.timestamp, now, isZh);
  const status = i18n.t(sessionStatusKey[row.status]);
  const detail = row.session ? formatDrawerSessionStatus(row.session, i18n, row.session.statusLabel || status) : status;
  const signal = row.status === 'attention' || !unread ? null
    : i18n.t(row.status === 'failed' ? 'projectAgent.workPanel.unreadFailure' : 'projectAgent.workPanel.unreadProgress');
  const isMatter = row.matterNumber !== undefined;
  const authoritative = presentation
    ?? (row.target.kind === 'matter'
      ? (row.target.matter.presentation ?? row.target.workSessions?.[0]?.presentation)
      : row.session?.presentation)
    ?? undefined;
  const presented = isMatter && row.target.kind === 'matter'
    ? matterPresentation({
      ...(row.target.workSessions?.length
        ? { ...row.target.matter, workSessions: row.target.workSessions }
        : row.target.matter),
      ...(authoritative ? { presentation: authoritative } : {}),
    })
    : null;
  const matterBlockedSession = !authoritative && isMatter && row.target.kind === 'matter'
    ? row.target.workSessions?.find(session => Boolean(deterministicGateBlockedCode(session.verificationV2)))
    : undefined;
  const blockedCode = authoritative
    ? undefined
    : isMatter
      ? (presented?.display === 'verification_failed' || row.status === 'verification_failed'
          ? deterministicGateBlockedCode((matterBlockedSession ?? row.session)?.verificationV2)
          : undefined)
      : (row.session && row.status !== 'delivered' && row.status !== 'cancelled'
          ? deterministicGateBlockedCode(row.session.verificationV2)
          : undefined);
  const tone = authoritative
    ? authoritative.tone
    : blockedCode ? (blockedCode === 'invalid_report' ? 'danger' : 'warn') : undefined;
  const matterStatus = authoritative
    ? authoritative.badgeLabel[isZh ? 'zh' : 'en']
    : blockedCode
      ? formatDeterministicGateFact(blockedCode, isZh)
      : presented ? i18n.t(presented.labelKey) : i18n.t(matterDisplayKey(matterState(row.status)));
  const matterHint = authoritative || blockedCode ? '' : presented?.hintKey ? i18n.t(presented.hintKey) : '';
  const dotStatus = authoritative
    ? presentationPhaseToDisplay(authoritative.phase)
    : presented?.display ?? row.status;
  const dotActive = authoritative
    ? (authoritative.phase === 'running' || authoritative.phase === 'settling')
    : isActiveMatterStatus(dotStatus, presented?.reviewPhase);
  const durationText = isMatter
    ? resolveRowDuration(row, authoritative, dotActive, now, i18n.locale)
    : null;
  const stamp = relative && absoluteTime ? new Date(row.timestamp).toLocaleTimeString(i18n.locale,
    { hour: '2-digit', minute: '2-digit' }) : relative;
  const title = isMatter ? `#${row.matterNumber} ${row.title}` : row.title || status;
  const context = [title, isMatter ? matterStatus : detail, matterHint, durationText].filter(Boolean);
  const rowLabel = [...context, signal, stamp].filter(Boolean).join(' · ');
  const tooltip = (row.session && !context.includes(detail) ? [...context, detail] : context).join('\n');
  const closeAction = authoritative?.actions.find(a => a.kind === 'close_matter' && a.enabled);
  const quickCancel = isMatter && onQuickCancel && row.target.kind === 'matter'
    && (canQuickCancelMatter(row.target.matter) || Boolean(closeAction));
  const body = <>
    {isMatter ? <CraftedObjectIcon kind="matter" size={17} /> : <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5"
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="8" cy="8" r={row.status === 'attention' ? 5.6 : 5.5} />{paths[row.status]}
    </svg>}
    <span className="bot-work-panel-row-title"><FrozenExecutorBadge identity={row.session?.runtimeIdentity} /><span className="bot-work-panel-row-title-text">{title}</span></span>
    {isMatter ? <span className="bot-work-matter-status"><span className="bot-work-status-dot" data-status={dotStatus} data-tone={tone} data-lifecycle={presented?.lifecycle} data-review-phase={presented?.reviewPhase} data-active={dotActive ? 'true' : undefined} aria-hidden="true" />
      <span>{matterHint || matterStatus}</span>
      {durationText ? <span className="bot-work-matter-duration">{durationText}</span> : null}
      <PeerIcon className="bot-work-matter-chevron" name="chevronRight" size={12} /></span>
      : row.status === 'attention' ? <span className="bot-work-panel-pending">{status}</span>
      : signal ? <span className="bot-work-panel-row-dot" title={signal} aria-hidden="true" /> : null}
    {!isMatter && relative ? <time dateTime={row.timestamp} title={new Date(row.timestamp).toLocaleString(i18n.locale)}>{stamp}</time> : null}
  </>;
  if (quickCancel && row.matterNumber !== undefined) {
    return <div className="bot-work-panel-row bot-work-matter-row"
      data-matter-row={row.matterId} data-status={dotStatus} data-tone={tone} aria-current={selected ? 'true' : undefined}>
      <button type="button" className="bot-work-panel-row-main" data-work-row={row.id} data-session-id={row.sessionId}
        aria-label={rowLabel} title={tooltip}
        onClick={() => onOpen(row)}>{body}</button>
      <MatterQuickClose
        number={row.matterNumber}
        isZh={isZh}
        actionLabel={closeAction?.label[isZh ? 'zh' : 'en']}
        onCancel={() => onQuickCancel(row)}
      />
    </div>;
  }
  return <button type="button" className="bot-work-panel-row"
    data-work-row={row.id} data-matter-row={row.matterId} data-session-id={row.sessionId}
    data-status={dotStatus} data-tone={tone} aria-current={selected ? 'true' : undefined}
    aria-label={rowLabel} title={tooltip}
    onClick={() => onOpen(row)}>{body}</button>;
}

function MatterQuickClose({ number, isZh, actionLabel, onCancel }: { number: number; isZh: boolean; actionLabel?: string; onCancel: () => Promise<boolean> }) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const titleLabel = actionLabel || (isZh ? '取消任务书' : 'Cancel matter');
  const confirmLabel = actionLabel || (isZh ? '确认取消' : 'Confirm cancel');
  if (!open) return <button type="button" className="bot-work-matter-close" title={titleLabel}
    aria-label={`${titleLabel} #${number}`}
    onClick={event => { event.stopPropagation(); setOpen(true); }}>
    <PeerIcon name="close" size={13} />
  </button>;
  return <div className="bot-work-matter-confirm" role="group" aria-label={`${titleLabel} #${number}？`}
    onClick={event => event.stopPropagation()}>
    <span>{`${titleLabel} #${number}${isZh ? '？' : '?'}`}</span>
    <button type="button" disabled={busy} onClick={() => setOpen(false)}>{isZh ? '算了' : 'Keep'}</button>
    <button type="button" className="is-confirm" disabled={busy} onClick={() => {
      setBusy(true);
      void onCancel().then(ok => { if (!ok) { setBusy(false); return; } setOpen(false); });
    }}>{confirmLabel}</button>
  </div>;
}
