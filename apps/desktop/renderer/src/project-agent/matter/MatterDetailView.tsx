import { MatterEvidence } from './MatterEvidence';
import { CopyButton } from '../../ui/CopyButton';
import { DirectProcess } from '../conversation/DirectProcess';
import { DirectToolApprovalCards } from '../conversation/DirectToolApprovalCards';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { projectInputWasReceived, type Matter, type MatterActivity, type MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { ExecutorIcon } from '../ExecutorIcon';
import { PeerIcon } from '../../ui/icons';
import { BotInputDeliveryControl } from '../conversation/BotRecoveryControl';
import { TaskCancelButton } from '../state/TaskCancellation';
import { canCancelTask, type BotWorkIndex } from '../state/botWorkState';
import type { DrawerSession } from '../state/drawerState';
import { MatterBadge, matterRunStatusLabel, MatterTime } from './MatterPrimitives';
import { createMatterOperationIds, matterDisplayTitle, matterRunKey, type useMatterDetail } from './matterState';

type MatterDetailRead = ReturnType<typeof useMatterDetail>;
type DecisionAnswer = { optionId: string; text?: never } | { optionId?: never; text: string };
const actorLabels: Record<string, string> = { user: '你', main_bot: '主 Bot', host: '宿主', worker: '子 Agent' };
const activityLabels: Record<string, string> = {
  matter_created: '建立任务书', matter_delivered: '验收结项', matter_reopened: '重开任务书', matter_cancelled: '取消任务书',
  matter_comment: '静默备注', matter_thread_message: '会话消息', worker_coordination: '协同记录',
  matter_reviewed: '验收记录', deliverable_linked: '关联交付物',
  created: '建立任务书', updated: '更新任务书', brief_updated: '更新约定', status_changed: '更新状态',
  run_dispatched: '派发执行', run_dispatch_rejected: '派发被拒绝', run_settled: '执行已结算',
  decision_asked: '请求决定', decision_answered: '已决定', comment: '评论',
  delivered: '已交付', reopened: '重开任务书', cancelled: '取消任务书', session_claimed: '认领旧会话',
};

export function runSession(run: MatterRun, workIndex: BotWorkIndex): DrawerSession | undefined {
  const session = workIndex.byId.get(run.sessionId);
  return session && (session.followUpEpoch ?? 0) === run.followUpEpoch ? session : undefined;
}

export function matterRunRole(run: MatterRun, session: DrawerSession | undefined, isZh: boolean) {
  return session?.title || (run.executionMode === 'read_only_review'
    ? (isZh ? '审阅' : 'Review')
    : (run.role === 'worker' ? (isZh ? '子 Agent' : 'Worker') : run.role));
}

export function matterRunModel(session: DrawerSession | undefined, isZh: boolean) {
  return [session?.modelLabel || (isZh ? '模型缺失' : 'Model unavailable'),
    session?.modelEffort || (isZh ? '强度缺失' : 'Effort unavailable')].join(' · ');
}

function runStatus(run: MatterRun, i18n: I18nRuntime) {
  const isZh = i18n.locale.startsWith('zh');
  if (run.state === 'running') return <MatterBadge status="in_progress" isZh={isZh} />;
  if (run.hostStatus === 'failed' || run.hostStatus === 'verification_failed') return <MatterBadge status="failed" isZh={isZh} />;
  if (run.hostStatus === 'cancelled') return <MatterBadge status="cancelled" isZh={isZh} />;
  if (run.state === 'waiting') return <MatterBadge status="waiting" isZh={isZh} />;
  if (run.state === 'queued') return <MatterBadge status="pending" isZh={isZh} />;
  return <span className="matter-badge">{matterRunStatusLabel(run.hostStatus || run.state, i18n)}</span>;
}

function references(activity: MatterActivity): string[] {
  const value = activity.payload?.evidenceRefs;
  return Array.isArray(value) ? [...new Set(value.filter((ref): ref is string => typeof ref === 'string'))] : [];
}

type OpenMatterEvidence = (ref: string, turnId?: string, task?: { sessionId: string; planId: string; followUpEpoch: number }) => void;

function ActivityRow({ activity, i18n, isZh, onEvidence, onQuote, onRun, steps }: {
  onRun?: () => void; steps?: import('react').ReactNode;
  activity: MatterActivity; i18n: I18nRuntime; isZh: boolean; onEvidence: (ref: string) => void; onQuote: (activity: MatterActivity) => void;
}) {
  const kind = activity.kind === 'run_dispatched' && activity.payload.state === 'rejected' ? 'run_dispatch_rejected' : activity.kind;
  const label = isZh ? activityLabels[kind] ?? kind : kind.replaceAll('_', ' ');
  const content = <>
    <code>#{activity.seq}</code>
    <div><strong>{isZh ? actorLabels[activity.actorKind] ?? activity.actorKind : activity.actorKind}</strong>
      {' · '}{label}{activity.body ? <p>{activity.body}</p> : null}
      {steps}
      {onRun && <button type="button" className="matter-text-button" onClick={onRun}>{isZh ? '进入执行现场' : 'Open run'} <PeerIcon name="chevronRight" size={12} /></button>}
      <MatterEvidence i18n={i18n} owner={label} refs={references(activity)} onOpen={onEvidence} />
    </div>
    <div><MatterTime value={activity.createdAt} isZh={isZh} />
      {activity.body ? <button type="button" className="matter-text-button" onClick={() => onQuote(activity)}>{isZh ? '引用' : 'Quote'}</button> : null}</div>
  </>;
  return <li data-matter-seq={activity.seq}>{kind === 'worker_coordination'
    ? <details><summary><PeerIcon name="chevronDown" size={12}/>{label} · {String(activity.payload.exchangeKind ?? '')}</summary>{content}</details>
    : content}</li>;
}

export function MatterDetailView({ workspaceId, matterId, focusDecision, read, hidden, workIndex, i18n, isZh, onRun, onEvidence }: {
  workspaceId: string; matterId: string; focusDecision?: boolean; read: MatterDetailRead; hidden: boolean;
  workIndex: BotWorkIndex; i18n: I18nRuntime; isZh: boolean;
  onRun: (run: MatterRun) => void; onEvidence: OpenMatterEvidence;
}) {
  const detail = read.value;
  const matter = detail?.matter;
  const scroll = useRef<HTMLDivElement>(null);
  const focusRestore = useRef<{ run: string; top: number } | null>(null);
  const composition = useCompositionGuard();
  const textarea = useRef<HTMLTextAreaElement>(null);
  const [draft, setDraft] = useState('');
  const [mode, setMode] = useState<'message' | 'comment' | 'decision'>('decision');
  const [quote, setQuote] = useState<MatterActivity | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [change, setChange] = useState<'reopen' | 'cancel' | null>(null);
  const [reason, setReason] = useState('');
  const operation = useRef(createMatterOperationIds());
  const lifecycle = useRef(createMatterOperationIds());
  const submitLock = useRef(false);
  const decision = matter?.needsYouDecision;
  const decisionCard = useRef<HTMLDivElement>(null);
  const focusedRequest = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    if (!hidden && focusDecision && decision && focusedRequest.current !== decision.requestId) {
      focusedRequest.current = decision.requestId;
      decisionCard.current?.scrollIntoView({ block: 'nearest' });
      decisionCard.current?.focus({ preventScroll: true });
    }
  }, [hidden, focusDecision, decision]);

  useLayoutEffect(() => {
    if (hidden || !focusRestore.current || !scroll.current) return;
    const anchor = focusRestore.current;
    focusRestore.current = null;
    scroll.current.scrollTop = anchor.top;
    scroll.current.querySelector<HTMLElement>(`[data-matter-run="${CSS.escape(anchor.run)}"]`)?.focus({ preventScroll: true });
  }, [hidden]);

  useEffect(() => {
    if (read.threadError !== 'MATTER_HISTORY_WITHHELD') return;
    setQuote(null);
  }, [read.threadError]);

  async function send(answer?: DecisionAnswer) {
    if (!matter || submitLock.current || (!answer && composition.active())) return;
    const text = draft.trim();
    if (!answer && !text) return;
    submitLock.current = true;
    setBusy(true); setError('');
    const request = decision && (answer || mode === 'decision')
      ? { requestId: decision.requestId, decisionRevision: decision.coordinationRevision, ...(answer ?? { text }) }
      : null;
    const submitted = request ? { answer: request, revision: matter.revision }
      : { text, mode, quote: quote?.seq };
    const operationId = operation.current.for(submitted);
    try {
      const result = request
        ? await clientApi.projectMatter({ method: 'answer_decision', workspaceId, matterId, operationId,
          revision: matter.revision, briefRevision: matter.briefRevision, answer: request })
        : mode === 'comment' ? await clientApi.projectMatter({ method: 'comment', workspaceId, matterId, operationId, body: text })
        : await clientApi.projectAgentSubmitInput({ workspaceId, matterId, inputId: operationId, text: quote
          ? `> #${quote.seq} ${quote.body.replaceAll('\n', '\n> ')}\n\n${text}` : text, surface: 'desktop' });
      const received = request || mode === 'comment' ? result.ok : projectInputWasReceived(result, workspaceId, operationId);
      if (!received) {
        setError('code' in result && result.code ? result.code : 'MATTER_UNAVAILABLE');
        return;
      }
      operation.current.clear();
      if (!answer) {
        setDraft(current => current.trim() === text ? '' : current);
        setQuote(current => current?.seq === quote?.seq ? null : current);
      }
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }

  async function changeStatus() {
    if (!matter || !change || !reason.trim() || submitLock.current) return;
    const payload = { method: change, workspaceId, matterId, revision: matter.revision, reason: reason.trim() };
    submitLock.current = true;
    setBusy(true); setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: lifecycle.current.for(payload) });
      if (!result.ok) { setError(result.code); return; }
      lifecycle.current.clear();
      setChange(null); setReason('');
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }

  const target = matter ? matterDisplayTitle(matter) : null;
  const indexedMessages = new Set(detail?.activities.map(row => row.payload.messageId));
  const remainingMessages = read.messages.filter(message => !indexedMessages.has(message.id));
  const refresh = () => { setError(''); void read.reload(); };
  const copy = error || read.error;
  return <main className="matter-detail" hidden={hidden} aria-label={target ?? (isZh ? '任务书' : 'Matter')}>
    <div ref={scroll} className="matter-detail-scroll">
      <div className="matter-detail-body">
        {copy ? <div className="matter-feedback" role="status">
          <span>{isZh ? '任务书操作未完成' : 'Matter operation incomplete'} ({copy})</span>
          <button className="matter-ghost" type="button" onClick={refresh}>{isZh ? '刷新' : 'Refresh'}</button>
        </div> : null}
        {detail && matter ? <>
          <MatterAgreement i18n={i18n} runs={detail.runs} matter={matter} git={matter.delivery?.git ?? detail.runs.find(run => run.git && !run.liveIsolationLost)?.git}
            isZh={isZh} busy={busy} change={change} reason={reason}
            onChange={setChange} onReason={setReason} onSubmit={() => void changeStatus()} onEvidence={onEvidence} />
          <section className="matter-section">
            <div className="matter-caption"><span>{isZh ? '执行与依据' : 'Execution and evidence'}</span>
              {matter.waiting ? <span title={matter.waiting.source.ref}>{matter.waiting.reason}</span> : null}</div>
            {detail.runs.map(run => {
              const session = runSession(run, workIndex);
              const key = matterRunKey(run);
              return <div className="matter-run" key={key}>
                <button type="button" className="matter-run-open" data-matter-run={key} onClick={() => {
                  focusRestore.current = { run: key, top: scroll.current?.scrollTop ?? 0 };
                  onRun(run);
                }}>
                  <span className="matter-run-head"><strong className="matter-role"><ExecutorIcon size={14} /><span>{matterRunRole(run, session, isZh)}</span></strong>
                    {runStatus(run, i18n)}{session?.modelLabel && <span className="matter-chip">{[session.modelLabel, session.modelEffort].filter(Boolean).join(' · ')}</span>}
                    <span className="matter-run-enter">{isZh ? '进入现场' : 'Open run'}<PeerIcon name="chevronRight" size={12} /></span></span>
                  <small>{isZh ? `第 ${run.followUpEpoch + 1} 轮续办` : `Follow-up round ${run.followUpEpoch + 1}`}</small>
                </button>
                {session && canCancelTask(session.status, session.cancelable) ? <TaskCancelButton task={session} i18n={i18n} /> : null}
              </div>;
            })}
            {!detail.runs.length ? <p>{isZh ? '暂无执行轮次' : 'No runs yet'}</p> : null}
            {detail.nextRunOffset !== null ? <button className="matter-text-button" type="button" onClick={() => void read.loadRuns()}>
              {isZh ? '加载更多执行轮次' : 'Load more runs'}</button> : null}
          </section>
          <section className="matter-section">
            <div className="matter-caption"><span>{isZh ? '协作与决定' : 'Discussion and decisions'}</span></div>
            {decision ? <div className="matter-decision" tabIndex={-1} ref={decisionCard}>
              <div className="matter-caption"><span className="matter-badge" data-status="needsYou">{isZh ? '待你决定' : 'Your decision'}</span>
                <span>{isZh ? '点选或在下方回复' : 'Choose an option or reply below'}</span></div>
              <p>{decision.context}</p>
              <strong>{decision.question}</strong>
              <div className="matter-actions">{decision.options.map(option => <button type="button" key={option.id}
                className={`matter-ghost${option.recommended ? ' matter-keycap' : ''}`} disabled={busy}
                onClick={() => void send({ optionId: option.id })}>{option.label}{option.recommended && (isZh?' · 推荐':' · Recommended')}</button>)}</div>
            </div> : null}
            <ol className="matter-timeline">
              {detail.activities.map(activity => {
                const payload = activity.payload;
                const target = typeof payload.run === 'object' && payload.run ? payload.run as Record<string, unknown> : payload;
                const run = detail.runs.find(candidate => candidate.sessionId === target.sessionId && candidate.followUpEpoch === target.followUpEpoch);
                const message = payload.sourceUnavailable ? undefined : read.messages.find(item => item.id === payload.messageId);
                return <ActivityRow i18n={i18n} key={activity.activityId} activity={activity} isZh={isZh}
                  steps={message && message.directSteps?.length ? <DirectProcess identity={JSON.stringify([workspaceId, matterId, message.id])} steps={message.directSteps} onOpenEvidence={ref => onEvidence(ref, message.turnId)} i18n={i18n}/> : undefined}
                  onRun={run ? () => onRun(run) : undefined} onEvidence={ref => {
                    const turn = message?.turnId ?? (typeof payload.turnId === 'string' ? payload.turnId : undefined);
                    const task = run && typeof target.planId === 'string'
                      ? { sessionId: run.sessionId, planId: target.planId, followUpEpoch: run.followUpEpoch } : undefined;
                    onEvidence(ref, turn, task);
                  }}
                  onQuote={item => { setQuote(item); textarea.current?.focus({ preventScroll: true }); }} />;
              })}
            </ol>
            {detail.nextActivitySeq !== null ? <button className="matter-text-button" type="button" onClick={() => void read.loadActivities()}>
              {isZh ? '加载更多活动' : 'Load more activity'}</button> : null}
            {hidden ? null : <DirectToolApprovalCards workspaceId={workspaceId} conversationId={matterId} i18n={i18n} />}
            <BotInputDeliveryControl workspaceId={workspaceId} matterId={matterId} blocker={read.deliveryBlocker ?? null}
              i18n={i18n} reload={() => void read.reload()} />
            {read.pendingInputsErrorCode ? <p role="status">{i18n.t('projectAgent.delivery.queueUnavailable')}</p> : null}
            {read.threadError ? <p>{isZh ? '线程历史不可读取' : 'Thread history unavailable'} ({read.threadError})</p> : null}
            {remainingMessages.length ? <ol className="matter-timeline">
              {remainingMessages.map(message => <li key={message.id}><PeerIcon name={message.kind === 'agent_reply' ? 'agentOrbit' : 'userRound'} size={12} />
                <div><strong>{message.kind === 'agent_reply' ? (isZh ? '主 Bot' : 'Bot') : (isZh ? '你' : 'You')}</strong><p>{message.content}</p>
                  {message.directSteps?.length ? <DirectProcess identity={JSON.stringify([workspaceId, matterId, message.id])}
                    steps={message.directSteps} onOpenEvidence={ref => onEvidence(ref, message.turnId)} i18n={i18n} /> : null}
                  {message.pending ? <small>{i18n.t('projectAgent.chat.receivedWaiting')}</small> : null}</div>
                <MatterTime value={message.createdAt} isZh={isZh} /></li>)}
            </ol> : null}
          </section>
        </> : !read.error ? <p role="status">{isZh ? '正在读取任务书' : 'Loading Matter'}</p> : null}
      </div>
    </div>
    {matter ? <form className="matter-composer" onSubmit={event => { event.preventDefault(); void send(); }}>
      <div className="ws-actions" role="group" aria-label={isZh?'输入用途':'Compose as'}>
        {decision && <button type="button" aria-pressed={mode==='decision'} onClick={()=>setMode('decision')}>{isZh?'回答决定':'Answer decision'}</button>}
        <button type="button" aria-pressed={mode==='message' || (!decision && mode==='decision')} onClick={()=>setMode('message')}>{isZh?'向主 Bot 发消息':'Message Bot'}</button>
        <button type="button" aria-pressed={mode==='comment'} onClick={()=>setMode('comment')}>{isZh?'静默备注':'Silent comment'}</button>
      </div><label htmlFor={`matter-input-${matterId}`}>{isZh ? '发到' : 'Send to'} #{matter.number} · {matter.title}</label>
      {quote ? <p>#{quote.seq} {quote.body}<button type="button" className="matter-text-button"
        onClick={() => setQuote(null)} aria-label={isZh ? '移除引用' : 'Remove quote'}><PeerIcon name="close" size={12} /></button></p> : null}
      <div className="matter-composer-input">
        <textarea id={`matter-input-${matterId}`} ref={textarea} rows={1} maxLength={decision ? 2000 : 12000} value={draft}
          onChange={event => setDraft(event.target.value)} onCompositionStart={event => composition.start(event.currentTarget)} onCompositionEnd={event => composition.end(event.currentTarget)}
          onKeyUp={event => composition.keyUp(event.nativeEvent)}
          onKeyDown={event => {
            if (event.key !== 'Enter' || event.shiftKey || composition.keyDown(event.nativeEvent)) return;
            event.preventDefault(); void send();
          }} placeholder={mode==='comment' ? (isZh?'添加备注，不唤醒 Bot…':'Add a note without waking the Bot…') : decision && mode==='decision' ? (isZh ? '输入你的决定…' : 'Type your decision…') : (isZh ? '输入内容…' : 'Write a message…')} />
        <button className="matter-ghost matter-keycap" type="submit" disabled={busy || !draft.trim()}>
          {isZh ? '发送' : 'Send'}
        </button>
      </div>
      {error ? <p className="matter-error" role="alert">{isZh ? '输入已保留，可以刷新后重试' : 'Draft kept. Refresh and retry.'}</p> : null}
    </form> : null}
  </main>;
}

function MatterAgreement({ i18n, matter, runs, git, isZh, busy, change, reason, onChange, onReason, onSubmit, onEvidence }: {
  i18n: I18nRuntime;
  matter: Matter; runs: readonly MatterRun[]; git: MatterRun['git']; isZh: boolean; busy: boolean; change: 'reopen' | 'cancel' | null; reason: string;
  onChange: (value: 'reopen' | 'cancel' | null) => void; onReason: (value: string) => void; onSubmit: () => void;
  onEvidence: (ref: string) => void;
}) {
  const action = matter.status === 'delivered' ? 'reopen' : matter.status === 'cancelled' || matter.cancelSettling ? null : 'cancel';
  const actionLabel = action === 'reopen' ? (isZh ? '重开' : 'Reopen') : (isZh ? '取消' : 'Cancel');
  const criteria = typeof matter.doneMeans === 'string' ? [{ id: 'done', text: matter.doneMeans, status: 'open' }] : matter.doneMeans;
  const deliveries = [...(matter.delivery ? [matter.delivery] : []), ...(matter.deliveryHistory ?? []).slice().reverse()];
  const deliverables=matter.deliverables ?? [];
  const round = runs.length ? Math.max(...runs.map(run => run.followUpEpoch)) + 1 : null;
  const met = criteria.filter(row => row.status === 'met').length;
  const evidenceLabels = new Map<string, string>();
  for (const item of deliverables) {
    const ref = item.sourceRef?.evidenceRef;
    if (typeof ref === 'string' && item.validity === 'available' && item.label && (item.kind !== 'evidence' || !evidenceLabels.has(ref))) evidenceLabels.set(ref, item.label);
  }
  const technical = JSON.stringify({ matterId: matter.matterId, briefRevision: matter.briefRevision,
    originKind: matter.source?.originKind ?? matter.origin.kind, git,
    runs: runs.map(run => ({ sessionId: run.sessionId, followUpEpoch: run.followUpEpoch,
      state: run.state, hostStatus: run.hostStatus, git: run.liveIsolationLost ? undefined : run.git })) }, null, 2);
  return <section className="matter-section matter-overview">
    <div className="matter-heading">
      <h2><PeerIcon name="fileText" size={18} />{matter.title}</h2>
      <div className="matter-actions"><MatterBadge status={matter.status} isZh={isZh} />
        {matter.needsYou ? <MatterBadge status="needsYou" isZh={isZh} /> : null}
        {action ? <button type="button" className="matter-ghost" disabled={busy} onClick={() => onChange(action)}>{actionLabel}</button> : null}</div>
    </div>
    <p className="matter-progress">{[round && (isZh ? `第 ${round} 轮续办` : `Follow-up round ${round}`),
      isZh ? `${criteria.length} 项验收标准已满足 ${met} 项` : `${met} of ${criteria.length} criteria met`].filter(Boolean).join(' · ')}</p>
    <p>{matter.goal}</p>
    {matter.constraints?.length ? <ul>{matter.constraints.map((constraint, index) => <li key={index}>{constraint}</li>)}</ul> : null}
    {matter.cancelReason ? <p>{matter.cancelReason}</p> : null}
    {change ? <form className="matter-actions" onSubmit={event => { event.preventDefault(); onSubmit(); }}>
      <input aria-label={isZh ? '原因' : 'Reason'} placeholder={isZh ? '原因' : 'Reason'} value={reason}
        onChange={event => onReason(event.target.value)} maxLength={1000} required autoFocus />
      <button type="submit" className="matter-ghost" disabled={busy || !reason.trim()}>{isZh ? '确认' : 'Confirm'} {actionLabel}</button>
      <button type="button" className="matter-text-button" onClick={() => onChange(null)}>{isZh ? '返回' : 'Back'}</button>
    </form> : null}
    <ul className="matter-done" aria-label={isZh ? '完成标准' : 'Done means'}>{criteria.map(item => <li key={item.id}>
      <span className="matter-criterion-mark" data-status={item.status || 'open'}><PeerIcon name={item.status === 'met' ? 'check' : item.status === 'waived' ? 'minus' : 'circle'} size={14} /></span>
      <span>{item.text}</span><small>{item.status === 'met' ? (isZh ? '已满足' : 'Met') : item.status === 'waived' ? (isZh ? '已豁免' : 'Waived') : (isZh ? '待完成' : 'Pending')}</small>
    </li>)}</ul>
    <div className="matter-actions">{deliverables.filter(item => item.validity === 'available' && !item.sourceRef?.evidenceRef).map(item =>
      <span key={item.deliverableId} className="matter-evidence"><PeerIcon name="fileText" size={14} />{item.label}</span>)}</div>
    {evidenceLabels.size > 0 && <MatterEvidence i18n={i18n} labels={evidenceLabels} refs={[...evidenceLabels.keys()].filter(ref => !deliveries.some(row => row.evidenceRefs?.includes(ref)))}
      owner={matter.title} onOpen={onEvidence} />}
    {deliveries.map((delivery, index) => <div key={`${delivery.deliveredAt}:${index}`}>
      <p>{delivery.summary}</p>
      <MatterEvidence i18n={i18n} owner={isZh ? '任务交付' : 'Task delivery'} labels={new Map<string, string>([...evidenceLabels, ...(delivery.artifacts ?? []).flatMap<[string, string]>(item =>
        item.ref && (item.title || item.label || item.path) ? [[item.ref, item.title || item.label || item.path!]] : [])])} refs={delivery.evidenceRefs ?? []} onOpen={onEvidence} />
      {delivery.artifacts?.length ? <div className="matter-actions">{delivery.artifacts.map((item, index) =>
        <span key={item.ref || item.path || index} className="matter-chip">{item.title || item.label || item.path || item.ref || item.kind}</span>)}</div> : null}
    </div>)}
    <details className="matter-technical"><summary><PeerIcon name="chevronRight" size={13} />{isZh ? '技术信息' : 'Technical information'}</summary>
      <CopyButton text={technical} zh={isZh} showLabel /><pre>{technical}</pre>
    </details>
  </section>;
}
