import { FrozenExecutorBadge } from '../ExecutorIcon';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { formatDrawerSessionStatus } from '../state/drawerState';
import { matterDisplayKey, matterPresentation, type MatterDisplayState } from '../state/matterDisplayState';
import { workPanelRelativeTime, type WorkPanelRow, type WorkPanelStatus } from '../state/botWorkPanelState';

const paths: Record<WorkPanelStatus, React.ReactNode> = {
  attention: <><path d="M8 5.2v3.2" /><circle cx="8" cy="10.8" r=".7" fill="currentColor" stroke="none" /></>,
  running: <path d="M8 2.5a5.5 5.5 0 0 1 0 11Z" fill="currentColor" stroke="none" />,
  review: null,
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

export function BotWorkSessionRow({ row, now, selected, unread, absoluteTime = false, i18n, onOpen }: {
  row: WorkPanelRow;
  now: number;
  selected?: boolean;
  unread?: boolean;
  absoluteTime?: boolean;
  i18n: I18nRuntime;
  onOpen: (row: WorkPanelRow) => void;
}) {
  const relative = workPanelRelativeTime(row.timestamp, now, Boolean(i18n.locale?.startsWith('zh')));
  const status = i18n.t(sessionStatusKey[row.status]);
  const detail = row.session ? formatDrawerSessionStatus(row.session, i18n, row.session.statusLabel || status) : status;
  const signal = row.status === 'attention' || !unread ? null
    : i18n.t(row.status === 'failed' ? 'projectAgent.workPanel.unreadFailure' : 'projectAgent.workPanel.unreadProgress');
  const isMatter = row.matterNumber !== undefined;
  const presented = isMatter && row.target.kind === 'matter' ? matterPresentation(row.target.matter) : null;
  const matterStatus = presented ? i18n.t(presented.labelKey) : i18n.t(matterDisplayKey(matterState(row.status)));
  const matterHint = presented?.hintKey ? i18n.t(presented.hintKey) : '';
  const stamp = relative && absoluteTime ? new Date(row.timestamp).toLocaleTimeString(i18n.locale,
    { hour: '2-digit', minute: '2-digit' }) : relative;
  const title = isMatter ? `#${row.matterNumber} ${row.title}` : row.title || status;
  return <button type="button" className="bot-work-panel-row"
    data-work-row={row.id} data-matter-row={row.matterId} data-session-id={row.sessionId}
    data-status={row.status} aria-current={selected ? 'true' : undefined}
    aria-label={[title, isMatter ? matterStatus : detail, matterHint, signal, stamp].filter(Boolean).join(' · ')} title={[title, detail, matterHint].filter(Boolean).join('\n')}
    onClick={() => onOpen(row)}>
    {isMatter ? <CraftedObjectIcon kind="matter" size={17} /> : <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5"
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="8" cy="8" r={row.status === 'attention' ? 5.6 : 5.5} />{paths[row.status]}
    </svg>}
    <span className="bot-work-panel-row-title"><FrozenExecutorBadge identity={row.session?.runtimeIdentity} />{title}</span>
    {isMatter ? <span className="bot-work-matter-status"><span className="bot-work-status-dot" data-status={presented?.display ?? row.status} data-lifecycle={presented?.lifecycle} aria-hidden="true" />
      {matterStatus}{matterHint ? <span className="matter-lifecycle-hint">{matterHint}</span> : null}<PeerIcon name="chevronRight" size={12} /></span>
      : row.status === 'attention' ? <span className="bot-work-panel-pending">{status}</span>
      : signal ? <span className="bot-work-panel-row-dot" title={signal} aria-hidden="true" /> : null}
    {!isMatter && relative ? <time dateTime={row.timestamp} title={new Date(row.timestamp).toLocaleString(i18n.locale)}>{stamp}</time> : null}
  </button>;
}
