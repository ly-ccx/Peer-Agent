import { FrozenExecutorBadge } from '../ExecutorIcon';
import type { I18nRuntime } from '@peer-agent/i18n';
import { formatDrawerSessionStatus } from '../state/drawerState';
import { workPanelRelativeTime, type WorkPanelRow, type WorkPanelStatus } from '../state/botWorkPanelState';

const paths: Record<WorkPanelStatus, React.ReactNode> = {
  attention: <><path d="M8 5.2v3.2" /><circle cx="8" cy="10.8" r=".7" fill="currentColor" stroke="none" /></>,
  running: <path d="M8 2.5a5.5 5.5 0 0 1 0 11Z" fill="currentColor" stroke="none" />,
  waiting: <path d="M8 4.8V8l2 1.4" />,
  delivered: <path d="m5.6 8.2 1.6 1.6 3.3-3.5" />,
  failed: <path d="m6 6 4 4m0-4-4 4" />,
  cancelled: <path d="M5.5 8h5" />,
};

export function BotWorkSessionRow({ row, now, selected, unread, i18n, onOpen }: {
  row: WorkPanelRow;
  now: number;
  selected?: boolean;
  unread?: boolean;
  i18n: I18nRuntime;
  onOpen: (row: WorkPanelRow) => void;
}) {
  const relative = workPanelRelativeTime(row.timestamp, now, Boolean(i18n.locale?.startsWith('zh')));
  const status = i18n.t(`projectAgent.workPanel.row.${row.status}`);
  const detail = row.session ? formatDrawerSessionStatus(row.session, i18n, row.session.statusLabel || status) : status;
  const signal = row.status === 'attention' || !unread ? null
    : i18n.t(row.status === 'failed' ? 'projectAgent.workPanel.unreadFailure' : 'projectAgent.workPanel.unreadProgress');
  const title = row.title || status;
  return <button type="button" className="bot-work-panel-row"
    data-work-row={row.id} data-matter-row={row.matterId} data-session-id={row.sessionId}
    data-status={row.status} aria-current={selected ? 'true' : undefined}
    aria-label={[title, detail, signal, relative].filter(Boolean).join(' · ')} title={`${title}\n${detail}`}
    onClick={() => onOpen(row)}>
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5"
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="8" cy="8" r={row.status === 'attention' ? 5.6 : 5.5} />{paths[row.status]}
    </svg>
    <span className="bot-work-panel-row-title"><FrozenExecutorBadge identity={row.session?.runtimeIdentity} />{title}</span>
    {row.status === 'attention' ? <span className="bot-work-panel-pending">{status}</span>
      : signal ? <span className="bot-work-panel-row-dot" title={signal} aria-hidden="true" /> : null}
    {relative ? <time dateTime={row.timestamp}>{relative}</time> : null}
  </button>;
}
