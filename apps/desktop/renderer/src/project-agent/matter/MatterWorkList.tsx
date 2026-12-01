import { useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { WORK_SESSION_STATUSES, type MatterGroup, type MatterList, type MatterSummary } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { MotionDetails } from '../../app/components/MotionDetails';
import { PeerIcon } from '../../ui/icons';
import { formatDrawerSessionStatus, type DrawerSession } from '../state/drawerState';
import { MatterBadge, MatterTime, matterSubline } from './MatterPrimitives';
import { createMatterOperationIds } from './matterState';

const claimable = new Set(['accepted', 'result_ready', 'cancelled', 'failed', 'superseded']);

export function MatterWorkList({ workspaceId, value, legacy, selectedId, loading, i18n, isZh, onMore, onOpen, onOpenLegacy, onClaimed }: {
  workspaceId: string;
  value: MatterList;
  legacy: readonly DrawerSession[];
  selectedId: string | null;
  loading: boolean;
  i18n: I18nRuntime;
  isZh: boolean;
  onMore: (group: MatterGroup) => void;
  onOpen: (matter: Pick<MatterSummary, 'matterId' | 'number' | 'title'>) => void;
  onOpenLegacy: (sessionId: string) => void;
  onClaimed: () => void;
}) {
  const [claim, setClaim] = useState<DrawerSession | null>(null);
  const row = (item: MatterSummary) => <button type="button" className="matter-list-row"
    key={item.matterId} data-matter-row={item.matterId} data-needs-you={item.needsYou}
    aria-current={item.matterId === selectedId ? 'true' : undefined} onClick={() => onOpen(item)}>
    <span className="matter-row-head"><MatterBadge status={item.needsYou ? 'needsYou' : item.status} isZh={isZh} />
      <code>#{item.number}</code><span className="matter-ellipsis" title={item.title}>{item.title}</span></span>
    <span className="matter-row-meta"><span className="matter-ellipsis" title={matterSubline(item, isZh)}>{matterSubline(item, isZh)}</span>
      <MatterTime value={item.lastEffectiveChangeAt} isZh={isZh} /></span>
  </button>;
  const groupRows = (group: MatterGroup) => <>
    {value[group].map(row)}
    {value[`${group}Cursor`] ? <button type="button" className="matter-text-button" disabled={loading} onClick={() => onMore(group)}>
      {group === 'delivered' ? (isZh ? '加载更多已交付' : 'Load more delivered') : (isZh ? '加载更多' : 'Load more')}
      <PeerIcon name="chevronRight" size={12} /></button> : null}
  </>;
  return <div className="matter-work-groups">
    {value.needsYou.length ? <section className="matter-work-group" data-group="needsYou">
      <h3>{isZh ? '需你处理' : 'Needs you'} ({value.needsYou.length})</h3>
      {groupRows('needsYou')}
    </section> : null}
    <section className="matter-work-group" data-group="active">
      <h3>{isZh ? '活跃任务书' : 'Active Matters'} ({value.active.length}{value.activeCursor ? '+' : ''})</h3>
      {groupRows('active')}
      {!value.active.length ? <p className="bot-work-panel-note">{isZh ? '暂无活跃任务书' : 'No active Matters'}</p> : null}
    </section>
    <WorkDisclosure label={isZh ? '已交付' : 'Delivered'} count={value.deliveredCursor ? `${value.delivered.length}+` : value.delivered.length} group="delivered">
      {groupRows('delivered')}
    </WorkDisclosure>
    <WorkDisclosure label={isZh ? '已取消' : 'Cancelled'} count={value.cancelledCount} group="cancelled">
      {groupRows('cancelled')}
    </WorkDisclosure>
    {legacy.length ? <WorkDisclosure label={isZh ? '未认领旧会话' : 'Unclaimed sessions'} count={legacy.length} group="legacy"
      initiallyOpen={legacy.some(item => item.status === 'failed' || item.status === 'verification_failed')}>
      {legacy.map(session => {
        const failed = session.status === 'failed' || session.status === 'verification_failed';
        const knownStatus = WORK_SESSION_STATUSES.find(value => value === session.status);
        const fallback = session.status === 'waiting_user' && session.followUp?.owner === 'bot'
          ? i18n.t('projectAgent.chat.work.waiting') : session.statusLabel || (knownStatus
            ? i18n.t(`projectAgent.chat.sessionState.${knownStatus}`) : i18n.t('projectAgent.chat.work.unavailable'));
        const detail = session.failure?.message || formatDrawerSessionStatus(session, i18n, fallback);
        return <div key={session.sessionId} className="matter-legacy">
          <button type="button" className="matter-list-row" data-session-id={session.sessionId} onClick={() => onOpenLegacy(session.sessionId)}>
            <span className="matter-row-head">{failed ? <MatterBadge status="failed" isZh={isZh} /> : null}
              <span className="matter-ellipsis" title={session.title}>{session.title}</span></span>
            <span className="matter-row-meta"><span className="matter-ellipsis" title={detail}>{detail}</span>
              <MatterTime value={session.endedAt || session.startedAt || session.spawnedAt} isZh={isZh} /></span>
          </button>
          {claimable.has(session.status) && claim?.sessionId !== session.sessionId ? <button type="button" className="matter-ghost matter-legacy-claim"
            onClick={() => setClaim(session)}>{isZh ? '认领为任务书' : 'Claim as Matter'}</button> : null}
          {claim?.sessionId === session.sessionId ? <ClaimMatter workspaceId={workspaceId} session={session} isZh={isZh}
            onCancel={() => setClaim(null)} onClaim={matter => { setClaim(null); onClaimed(); onOpen(matter); }} /> : null}
        </div>;
      })}
    </WorkDisclosure> : null}
  </div>;
}

function WorkDisclosure({ label, count, group, initiallyOpen = false, children }: {
  label: string; count: number | string; group: string; initiallyOpen?: boolean; children: ReactNode;
}) {
  const [open, setOpen] = useState(initiallyOpen);
  return <MotionDetails className="matter-work-disclosure" data-group={group} open={open}
    onToggle={event => { if (event.target === event.currentTarget) setOpen(event.currentTarget.open); }}>
    <summary><PeerIcon name="chevronDown" size={12} />{label} · {count}</summary>
    <div className="matter-work-group">{children}</div>
  </MotionDetails>;
}

function ClaimMatter({ workspaceId, session, isZh, onCancel, onClaim }: {
  workspaceId: string; session: DrawerSession; isZh: boolean; onCancel: () => void;
  onClaim: (matter: Pick<MatterSummary, 'matterId' | 'number' | 'title'>) => void;
}) {
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const operation = useRef(createMatterOperationIds());
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const data = new FormData(event.currentTarget);
    const title = String(data.get('title')).trim();
    const goal = String(data.get('goal')).trim();
    const doneMeans = String(data.get('doneMeans')).trim();
    if (!title || !goal || !doneMeans) return;
    const claim = { sessionId: session.sessionId, brief: { title, goal, doneMeans } };
    setBusy(true); setError('');
    try {
      const receipt = await clientApi.projectMatter({
        method: 'claim_session', workspaceId, claim, operationId: operation.current.for(claim),
      });
      if (receipt.ok) onClaim({ matterId: receipt.matterId, number: receipt.number, title });
      else setError(receipt.code);
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally { setBusy(false); }
  }
  return <form className="matter-claim" onSubmit={event => void submit(event)}>
    <label>{isZh ? '标题' : 'Title'}<input name="title" defaultValue={session.title} maxLength={240} required autoFocus /></label>
    <label>{isZh ? '目标' : 'Goal'}<textarea name="goal" defaultValue={session.summary} maxLength={4000} required /></label>
    <label>{isZh ? '完成标准' : 'Done means'}<textarea name="doneMeans" maxLength={1000} required /></label>
    {error ? <p role="alert">{error}</p> : null}
    <div className="matter-actions">
      <button className="matter-ghost" type="button" disabled={busy} onClick={onCancel}>{isZh ? '取消' : 'Cancel'}</button>
      <button className="matter-ghost matter-keycap" type="submit" disabled={busy}>{isZh ? '确认认领' : 'Confirm claim'}</button>
    </div>
  </form>;
}
