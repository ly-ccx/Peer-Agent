import type { I18nRuntime } from '@peer-agent/i18n';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import { formatDrawerSessionStatus, isTaskStatusSpinning, type DrawerSession } from '../state/drawerState';
import { workPanelNeedsUser, workPanelRelativeTime, workPanelRowTone, workPanelSessionTime, type WorkPanelLane } from '../state/botWorkPanelState';

const icons = { attention: 'info', queued: 'circle', running: 'loader', delivered: 'check', failed: 'close', cancelled: 'minus' } as const;

export function BotWorkSessionRow({ session, question, lane, now, i18n, onOpen }: {
  readonly session: DrawerSession;
  readonly question?: string;
  readonly lane: WorkPanelLane;
  readonly now: number;
  readonly i18n: I18nRuntime;
  readonly onOpen: (sessionId: string) => void;
}) {
  const decisionQuestion = session.coordinationDecision?.question ?? question;
  const tone = workPanelRowTone(session, lane, decisionQuestion !== undefined);
  const knownStatus = WORK_SESSION_STATUSES.find(value => value === session.status);
  const statusLabel = knownStatus ? i18n.t(`projectAgent.chat.sessionState.${knownStatus}`) : i18n.t('projectAgent.chat.work.unavailable');
  const decisionLabel = lane === 'needsYou' && workPanelNeedsUser(session) ? session.statusLabel : '';
  const status = formatDrawerSessionStatus(session, i18n,
    session.status === 'waiting_user' && session.followUp?.owner === 'bot' ? i18n.t('projectAgent.chat.work.waiting')
      : decisionLabel || statusLabel);
  const title = session.title && session.title !== session.sessionId ? session.title : i18n.t('projectAgent.chat.work.related');
  const timestamp = workPanelSessionTime(session);
  const relativeTime = workPanelRelativeTime(timestamp, now, Boolean(i18n.locale?.startsWith('zh')));
  const spin = tone === 'running' && isTaskStatusSpinning(session) && session.coordination?.phase !== 'stopping';
  return <button type="button" className="bot-work-panel-session" data-tone={tone} data-session-id={session.sessionId}
    aria-label={`${title} · ${status}${relativeTime ? ` · ${relativeTime}` : ''}`}
    title={[title, status, decisionQuestion].filter(Boolean).join('\n')} onClick={() => onOpen(session.sessionId)}>
    <PeerIcon name={icons[tone]} size={14} className={spin ? 'motion-spin' : undefined} />
    <span className="bot-work-panel-row-title">{title}</span>
    {tone === 'attention' || tone === 'running' || tone === 'failed' ? <span className="bot-work-panel-row-dot" aria-hidden="true" /> : null}
    {relativeTime ? <time dateTime={timestamp}>{relativeTime}</time> : null}
  </button>;
}
