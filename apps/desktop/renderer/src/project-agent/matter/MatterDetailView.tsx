import { MatterEvidence, matterEvidenceTask, type OpenMatterEvidence } from './MatterEvidence';
import { DirectToolApprovalCards } from '../conversation/DirectToolApprovalCards';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { projectInputWasReceived, type Matter, type MatterActivity, type MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { MatterObjects } from './MatterObjects';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import { BotInputDeliveryControl } from '../conversation/BotRecoveryControl';
import type { BotWorkIndex } from '../state/botWorkState';
import { MatterTime } from './MatterPrimitives';
import { createMatterOperationIds, matterDisplayTitle, matterRunKey, type useMatterDetail } from './matterState';
import { deriveMatterDisplayState, matterPresentation } from '../state/matterDisplayState';
import { matterCancelConfirmCopy, matterCancelReason, matterHasLiveRun } from './collaboration';

import { MatterDossier } from './MatterDossier';
import { MatterLedgerControls } from './MatterLedgerControls';
import { MatterLedgerDecision, matterLedgerDecisions } from './MatterLedgerDecision';

type MatterDetailRead = ReturnType<typeof useMatterDetail>;
type DecisionAnswer = { optionId: string; text?: never } | { optionId?: never; text: string };
const actorLabels: Record<string, string> = { user: '你', main_bot: '主机器人', host: '执行端', worker: '协作助手' };
const activityLabels: Record<string, string> = {
  matter_created: '建立任务书', matter_delivered: '验收结项', matter_reopened: '重开任务书', matter_cancelled: '取消任务书',
  matter_comment: '静默备注', matter_thread_message: '会话消息', worker_coordination: '协同记录',
  matter_reviewed: '验收记录', deliverable_linked: '关联交付物',
  created: '建立任务书', updated: '更新任务书', brief_updated: '更新约定', status_changed: '更新状态',
  run_dispatched: '派发执行', run_dispatch_rejected: '派发被拒绝', run_settled: '执行已结算',
  decision_asked: '请求决定', decision_answered: '已决定', comment: '评论',
  matter_force_closed: '强制结案', external_linked: '关联外链', matter_waiting: '更新等待状态', external_progress: '外部引擎提报',
  delivered: '已交付', reopened: '重开任务书', cancelled: '取消任务书', session_claimed: '认领旧会话',
};

function references(activity: MatterActivity): string[] {
  const value = activity.payload?.evidenceRefs;
  return Array.isArray(value) ? [...new Set(value.filter((ref): ref is string => typeof ref === 'string'))] : [];
}

const milestoneKinds = new Set([
  'created', 'matter_created', 'matter_delivered', 'delivered', 'matter_reopened', 'reopened',
  'matter_cancelled', 'cancelled', 'matter_comment', 'comment', 'matter_thread_message', 'worker_coordination',
  'matter_reviewed', 'deliverable_linked', 'matter_force_closed', 'external_linked', 'matter_waiting', 'external_progress', 'brief_updated', 'status_changed', 'run_dispatch_rejected', 'run_settled',
]);

export function MatterDetailView({ workspaceId, matterId, focusDecision, dossier, diffPath, read, hidden, workIndex, i18n, isZh, botName, onOrigin, onRun, onEvidence }: {
  workspaceId: string; matterId: string; focusDecision?: boolean;
  dossier?: 'report' | 'spec' | 'diff' | 'timeline'; diffPath?: string;
  read: MatterDetailRead; hidden: boolean;
  workIndex: BotWorkIndex; i18n: I18nRuntime; isZh: boolean; botName?: string;
  onOrigin?: (messageId: string, groupId?: string) => void;
  onRun: (run: MatterRun) => void; onEvidence: OpenMatterEvidence;
}) {
  const detail = read.value;
  const matter = detail?.matter;
  const scroll = useRef<HTMLDivElement>(null);
  const focusRestore = useRef<{ run: string; top: number } | null>(null);
  const composition = useCompositionGuard();
  const textarea = useRef<HTMLTextAreaElement>(null);
  const [draft, setDraft] = useState('');
  const [mode, setMode] = useState<'message' | 'comment' | 'decision'>('message');
  const [quote, setQuote] = useState<MatterActivity | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [change, setChange] = useState<'reopen' | 'cancel' | null>(null);
  const operation = useRef(createMatterOperationIds());
  const lifecycle = useRef(createMatterOperationIds());
  const submitLock = useRef(false);
  const decision = matter?.needsYouDecision?.answerReceiptId ? null : matter?.needsYouDecision;
  const decisionRows = matterLedgerDecisions(detail?.activities ?? [], matter?.needsYouDecision);
  const activeMode = mode === 'decision' && !decision ? 'message' : mode;
  const host = botName || (isZh ? '主机器人' : 'Bot');
  const decisionCard = useRef<HTMLDivElement>(null);
  const focusedRequest = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    if (!hidden && focusDecision && decision && decisionCard.current && focusedRequest.current === undefined) {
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
    if (!answer && mode === 'decision' && !decision) {
      setMode('message');
      return;
    }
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
    if (!matter || !change || submitLock.current) return;
    const reason = change === 'cancel' ? matterCancelReason('', isZh) : (isZh ? '用户手动重开' : 'Reopened by user');
    const payload = { method: change, workspaceId, matterId, revision: matter.revision, reason };
    submitLock.current = true;
    setBusy(true); setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: lifecycle.current.for(payload) });
      if (!result.ok) { setError(result.code); return; }
      lifecycle.current.clear();
      setChange(null);
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }

  const target = matter ? matterDisplayTitle(matter) : null;
  const messages = new Map(read.messages.map(message => [message.id, message]));
  const milestones = (detail?.activities ?? []).filter(activity => milestoneKinds.has(activity.kind)
    || activity.kind === 'run_dispatched' && activity.payload.state === 'rejected');
  const [showEarlierDecisions, setShowEarlierDecisions] = useState(false);
  const latestDecision = decisionRows.at(-1)?.[0];
  const actions = matter?.actions;
  const statusAction = matter && (actions?.reopen ?? matter.status === 'delivered') ? 'reopen'
    : matter && (actions?.cancel ?? (matter.status !== 'cancelled' && !matter.cancelSettling)) ? 'cancel' : null;
  const statusActionLabel = statusAction === 'reopen' ? (isZh ? '重开' : 'Reopen') : (isZh ? '取消任务书' : 'Cancel matter');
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
          <MatterCover workspaceId={workspaceId} matter={matter} runs={detail.runs} botName={host} isZh={isZh} i18n={i18n} onOrigin={onOrigin}
            dossier={dossier} diffPath={diffPath} onRefresh={refresh}
            onEvidence={onEvidence} confirm={change} busy={busy} onConfirm={() => void changeStatus()} onDismiss={() => setChange(null)}
            action={statusAction ? <button type="button" className="matter-ledger-cancel" aria-expanded={change === statusAction}
              disabled={busy} onClick={() => setChange(current => current === statusAction ? null : statusAction)}>
              {statusAction === 'cancel' ? <PeerIcon name="close" size={13} /> : null}{statusActionLabel}
            </button> : null} createdAt={detail.activities.find(item => item.kind === 'created')?.createdAt} />
          <section className="matter-ledger-section">
            {decisionRows.map(([id, card]) => (id === decision?.requestId || id === latestDecision || showEarlierDecisions) &&
              <MatterLedgerDecision key={id} card={card} isZh={isZh} disabled={busy || actions?.answer === false}
                anchor={id === decision?.requestId ? decisionCard : undefined}
                onOption={optionId => void send({ optionId })}
                onFreeText={() => { setMode('decision'); textarea.current?.focus({ preventScroll: true }); }} />)}
            {decisionRows.length > (decision && decision.requestId !== latestDecision ? 2 : 1) && <button type="button"
              className="matter-text-button" aria-expanded={showEarlierDecisions} onClick={() => setShowEarlierDecisions(value => !value)}>
              {showEarlierDecisions ? (isZh ? '收起较早的决定' : 'Hide earlier decisions') : (isZh ? '查看较早的决定' : 'Show earlier decisions')}
            </button>}
            <MatterStateDetails workspaceId={workspaceId} matter={matter} runs={detail.runs} i18n={i18n} error={error}
              onEvidence={onEvidence} onRecovery={() => { setMode('message'); textarea.current?.focus({ preventScroll: true }); }} />
            {!hidden && <DirectToolApprovalCards workspaceId={workspaceId} conversationId={matterId} i18n={i18n} />}
            <BotInputDeliveryControl workspaceId={workspaceId} matterId={matterId} blocker={read.deliveryBlocker ?? null}
              i18n={i18n} reload={() => void read.reload()} />
            {read.pendingInputsErrorCode && <p role="status">{i18n.t('projectAgent.delivery.queueUnavailable')}</p>}
          </section>
          <section className="matter-ledger-section matter-ledger-links">
            <h3>{isZh ? '关联执行与外链' : 'Runs and links'}</h3>
            <MatterLedgerControls key={matterId} workspaceId={workspaceId} matter={matter} runs={detail.runs}
              zh={isZh} onRefresh={() => void read.reload()} />
            <MatterObjects activityRefs={detail.activities.flatMap(references)} workspaceId={workspaceId} matter={matter} runs={detail.runs} workIndex={workIndex}
              onRun={run => {
                focusRestore.current = { run: matterRunKey(run), top: scroll.current?.scrollTop ?? 0 };
                onRun(run);
              }} onEvidence={onEvidence} i18n={i18n} loadMore={detail.nextRunOffset !== null ? () => void read.loadRuns() : undefined} />
          </section>
          <section className="matter-ledger-section">
            <h3>{isZh ? '关键进展' : 'Milestones'}</h3>
            <ol className="matter-ledger-feed">
              {milestones.map(activity => {
                const payload = activity.payload;
                const target = typeof payload.run === 'object' && payload.run ? payload.run as Record<string, unknown> : payload;
                const run = detail.runs.find(candidate => candidate.sessionId === target.sessionId && candidate.followUpEpoch === target.followUpEpoch);
                const message = typeof payload.messageId === 'string' && !payload.sourceUnavailable ? messages.get(payload.messageId) : undefined;
                const turnId = message?.turnId ?? (typeof payload.turnId === 'string' ? payload.turnId : undefined);
                const task = run && typeof target.planId === 'string'
                  ? { sessionId: run.sessionId, planId: target.planId, followUpEpoch: run.followUpEpoch } : matterEvidenceTask(run);
                const kind = activity.kind === 'run_dispatched' ? 'run_dispatch_rejected' : activity.kind;
                const label = isZh ? activityLabels[kind] ?? kind : kind.replaceAll('_', ' ');
                const actor = isZh ? actorLabels[activity.actorKind] ?? activity.actorKind : activity.actorKind.replaceAll('_', ' ');
                const body = activity.body || message?.content;
                const coordinate = payload.exchangeKind === 'delivery' ? (isZh ? '决定已投递' : 'Decision delivered')
                  : payload.exchangeKind === 'parent_answer' ? (isZh ? '主持机器人已答复' : 'Host Bot answered') : undefined;
                return <li key={activity.activityId} data-matter-seq={activity.seq}>
                  <header><strong>{coordinate || `${label} · ${actor}`}</strong><MatterTime value={activity.createdAt} isZh={isZh} /></header>
                  {body && <p>{body}</p>}
                  <MatterEvidence i18n={i18n} owner={label} refs={references(activity)} onOpen={ref => onEvidence(ref, turnId, task)}
                    context={{ workspaceId, matterId, turnId, task }} />
                  {activity.body && <button type="button" className="matter-text-button"
                    onClick={() => { setQuote(activity); setMode('message'); textarea.current?.focus({ preventScroll: true }); }}>
                    {isZh ? '引用' : 'Quote'}
                  </button>}
                </li>;
              })}
            </ol>
            {detail.nextActivitySeq !== null && <button className="matter-text-button" type="button" onClick={() => void read.loadActivities()}>
              {isZh ? '加载更多进展' : 'Load more milestones'}</button>}
            {read.threadError && <p role="status">{isZh ? '线程历史不可读取' : 'Thread history unavailable'} ({read.threadError})</p>}
            {read.messages.some(message => message.pending) && <p role="status">{i18n.t('projectAgent.chat.receivedWaiting')}</p>}
          </section>
        </> : !read.error ? <p role="status">{isZh ? '正在读取任务书' : 'Loading Matter'}</p> : null}
      </div>
    </div>
    {matter ? <form className="matter-composer" onSubmit={event => { event.preventDefault(); void send(); }}>
      {quote ? <p className="matter-composer-quote">#{quote.seq} {quote.body}<button type="button" className="matter-text-button"
        onClick={() => setQuote(null)} aria-label={isZh ? '移除引用' : 'Remove quote'}><PeerIcon name="close" size={12} /></button></p> : null}
      <div className="matter-composer-card">
        <textarea id={`matter-input-${matterId}`} className="matter-composer-field" ref={textarea} rows={1} maxLength={activeMode === 'decision' ? 2000 : 12000} value={draft}
          aria-label={activeMode === 'comment'
            ? (isZh ? '静默备注 · 仅记录在任务书' : 'Silent note · recorded in this matter')
            : activeMode === 'decision' ? (isZh ? '自由回答 · 提交你的决定' : 'Free answer · submit your decision')
            : (isZh ? `发给 ${host} · 任务书 #${matter.number}（不污染主聊天）` : `To ${host} · Matter #${matter.number} (separate from main chat)`)}
          onChange={event => setDraft(event.target.value)} onCompositionStart={event => composition.start(event.currentTarget)} onCompositionEnd={event => composition.end(event.currentTarget)}
          onKeyUp={event => composition.keyUp(event.nativeEvent)}
          onKeyDown={event => {
            if (event.key !== 'Enter' || event.shiftKey || composition.keyDown(event.nativeEvent)) return;
            event.preventDefault(); void send();
          }} placeholder={activeMode==='comment' ? (isZh?'添加备注，机器人不会收到提醒…':'Add a note without waking the Bot…') : activeMode==='decision' ? (isZh ? '输入你的决定…' : 'Type your decision…') : (isZh ? '输入内容…' : 'Write a message…')} />
        <div className="matter-composer-bar">
          <span className="matter-composer-hint">{activeMode === 'decision'
            ? (isZh ? '提交你的决定' : 'Submit your decision')
            : activeMode === 'comment'
              ? (isZh ? '备注只留在本任务书' : 'Note stays on this Matter')
              : (isZh ? '仅作用于本任务书' : 'Only this Matter')}</span>
          {activeMode !== 'decision' ? <button className="matter-composer-note" type="button" aria-pressed={activeMode === 'comment'}
            onClick={() => setMode(activeMode === 'message' ? 'comment' : 'message')}>
            {activeMode === 'message' ? (isZh ? '静默备注' : 'Silent note') : (isZh ? '发给机器人' : 'Message Bot')}
          </button> : <span />}
          <button className="matter-composer-send" type="submit" aria-label={isZh ? '发送' : 'Send'}
            disabled={busy || !draft.trim() || actions?.[activeMode === 'message' ? 'send' : activeMode === 'comment' ? 'comment' : 'answer'] === false}>
            <PeerIcon name="arrowUp" size={14} />
          </button>
        </div>
      </div>
      {error ? <p className="matter-error" role="alert">{isZh ? '输入已保留，可以刷新后重试' : 'Draft kept. Refresh and retry.'}</p> : null}
    </form> : null}
  </main>;
}

function MatterCover({ workspaceId, matter, runs, botName, isZh, i18n, onOrigin, onEvidence, createdAt, action, confirm, busy, onConfirm, onDismiss, dossier, diffPath, onRefresh }: {
  workspaceId: string; matter: Matter; runs: readonly MatterRun[]; botName: string; isZh: boolean; i18n: I18nRuntime; createdAt?: string; action: React.ReactNode;
  confirm: 'reopen' | 'cancel' | null; busy: boolean; onConfirm: () => void; onDismiss: () => void;
  dossier?: 'report' | 'spec' | 'diff' | 'timeline'; diffPath?: string; onRefresh: () => void;
  onOrigin?: (message: string, groupId?: string) => void;
  onEvidence: OpenMatterEvidence;
}) {
  const presented = matterPresentation({ ...matter, runs });
  const status = presented.display;
  const source = matter.source;
  const message = source?.validity === 'available'
    ? source.originKind === 'group_chat' ? source.originMessageId : source.messageId
    : !source ? matter.originMessageId : undefined;
  const groupId = source?.validity === 'available' && source.originKind === 'group_chat' ? source.originGroupChatId : undefined;
  const criteria = typeof matter.doneMeans === 'string' ? [{ id: 'done', text: matter.doneMeans, status: 'open' }] : matter.doneMeans;
  const review = matter.delivery?.review ?? (matter.review?.briefRevision === matter.briefRevision ? matter.review : undefined);
  const reviewed = new Map(review?.criteria.map(criterion => [criterion.criterionId, criterion]));
  const candidate = review?.candidate;
  const proofTask = candidate && 'sessionId' in candidate ? matterEvidenceTask(runs.find(run =>
    run.sessionId === candidate.sessionId && run.followUpEpoch === candidate.followUpEpoch)) : undefined;
  const met = criteria.filter(item => item.status === 'met').length;
  return <>
    <header className="matter-ledger-cover">
      <div><CraftedObjectIcon kind="matter" size={23} /><h2><code>#{matter.number}</code> {matter.title}</h2></div>
      <div className="matter-ledger-meta">
        <span className="matter-ledger-status" data-status={status} data-lifecycle={presented.lifecycle}
          title={presented.hintKey ? i18n.t(presented.hintKey) : undefined}>{i18n.t(presented.labelKey)}
          {presented.hintKey ? <span className="matter-lifecycle-hint">{i18n.t(presented.hintKey)}</span> : null}
        </span>
        <span>{isZh ? '主持' : 'Host'} {botName}</span>
        {message && onOrigin && <button className="matter-text-button" type="button" onClick={() => onOrigin(message, groupId)}>
          {groupId ? (isZh ? '群聊来源' : 'Group origin') : (isZh ? '主对话' : 'Main chat')}
          {createdAt && <time dateTime={createdAt}>{new Date(createdAt).toLocaleTimeString(isZh ? 'zh-CN' : 'en',
            { hour: '2-digit', minute: '2-digit' })}</time>}
          <PeerIcon name="arrowUpRight" size={12} />
        </button>}
        {action}
      </div>
    </header>
    {confirm ? <MatterStatusConfirm kind={confirm} number={matter.number} live={matterHasLiveRun(runs)} isZh={isZh} busy={busy} onConfirm={onConfirm} onDismiss={onDismiss} /> : null}
    <section className="matter-ledger-section">
      <header className="matter-ledger-heading"><h3>{isZh ? '完成标准' : 'Done means'}</h3>
        <span>{met} / {criteria.length} {isZh ? '已验' : 'verified'}</span></header>
      <ul className="matter-ledger-criteria">{criteria.map(item => {
        const verification = reviewed.get(item.id);
        const refs = verification?.status === item.status ? verification?.evidenceRefs ?? [] : [];
        return <li key={item.id}>
          <span className="matter-criterion-mark" data-status={item.status || 'open'}><PeerIcon name={item.status === 'met' ? 'check' : item.status === 'waived' ? 'minus' : 'circle'} size={14} /></span>
          <span>{item.text}</span>
          <small>{item.status === 'met' ? (isZh ? '已验' : 'Verified') : item.status === 'waived' ? (isZh ? '已豁免' : 'Waived') : (isZh ? '待验' : 'Pending')}</small>
          {refs.map(ref => <button key={ref} className="matter-text-button" type="button" onClick={() => onEvidence(ref, undefined, proofTask)}>
            {isZh ? '证据' : 'Evidence'}<PeerIcon name="arrowUpRight" size={11} />
          </button>)}
        </li>;
      })}</ul>
    </section>
    <MatterDossier workspaceId={workspaceId} matter={matter} isZh={isZh}
      dossier={dossier} diffPath={diffPath} onRefresh={onRefresh} />
  </>;
}

function MatterStatusConfirm({ kind, number, live, isZh, busy, onConfirm, onDismiss }: {
  kind: 'reopen' | 'cancel'; number: number; live: boolean; isZh: boolean; busy: boolean;
  onConfirm: () => void; onDismiss: () => void;
}) {
  const copy = kind === 'cancel'
    ? matterCancelConfirmCopy(number, live, isZh)
    : (isZh ? `确认重开任务书 #${number}？` : `Reopen matter #${number}?`);
  return <div className="matter-status-confirm" role="group" aria-label={copy}>
    <p>{copy}</p>
    <button type="button" className="matter-status-confirm-go" disabled={busy} onClick={onConfirm}>
      {kind === 'cancel' ? (isZh ? '确认取消' : 'Confirm cancel') : (isZh ? '确认重开' : 'Confirm reopen')}
    </button>
    <button type="button" className="matter-status-confirm-back" disabled={busy} onClick={onDismiss}>{isZh ? '返回' : 'Back'}</button>
  </div>;
}

function MatterStateDetails({ workspaceId, matter, runs, i18n, error, onEvidence, onRecovery }: {
  workspaceId: string; matter: Matter; runs: readonly MatterRun[]; i18n: I18nRuntime; error: string;
  onEvidence: OpenMatterEvidence; onRecovery: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const deliveries = [...(matter.delivery ? [matter.delivery] : []), ...[...matter.deliveryHistory].reverse()];
  const status = deriveMatterDisplayState({ ...matter, runs });
  const remaining = matter.review?.briefRevision === matter.briefRevision ? matter.review.remainingCriteria : undefined;
  const openPulls = (matter.deliverables ?? []).filter(item => item.kind === 'pr' && item.validity === 'available'
    && item.sourceRef.observedState === 'open');
  const reasons = [
    ...openPulls.map(item => zh ? `${item.label} · 已观测为开放` : `${item.label} · observed open`),
    typeof remaining === 'number' && remaining > 0 ? (zh ? `${remaining} 项完成标准待核验` : `${remaining} criteria await review`) : null,
    matter.review?.candidateAvailable === false ? (zh ? '验收版本已不可读取' : 'The reviewed version is unavailable') : null,
    error.startsWith('DELIVERY_') ? error : null,
  ].filter(Boolean);
  return <>
    {matter.waiting && matter.waiting.source.ref !== matter.needsYouDecision?.requestId && <div className="matter-ledger-banner" data-tone="wait">
      <strong>{zh ? '等待中' : 'Waiting'}</strong><p>{matter.waiting.reason}</p>
    </div>}
    {status !== 'delivered' && reasons.length > 0 && <div className="matter-ledger-banner" data-tone="warning" role="status">
      <strong>{zh ? '结项前待核对' : 'Before closing'}</strong>
      {reasons.map(reason => <p key={reason}>{reason}</p>)}
    </div>}
    {status === 'blocked' && <div className="matter-ledger-banner" data-tone="warning">
      <strong>{zh ? '执行受阻' : 'Execution blocked'}</strong>
      <p>{zh ? '展开关联执行可查看失败原因和各次记录。' : 'Open the linked runs for failure details and attempt records.'}</p>
      {matter.actions?.send !== false && <button className="matter-text-button" type="button" onClick={onRecovery}>
        {zh ? '联系主持机器人' : 'Message the host Bot'}
      </button>}
    </div>}
    {matter.cancelReason && <p>{matter.cancelReason}</p>}
    {deliveries.map((delivery, index) => {
      const candidate = delivery.review?.candidate;
      const task = candidate && 'sessionId' in candidate ? matterEvidenceTask(runs.find(run =>
        run.sessionId === candidate.sessionId && run.followUpEpoch === candidate.followUpEpoch)) : undefined;
      return <div className="matter-ledger-banner" key={delivery.deliveredAt} data-tone="success">
        <header><strong>{zh ? '交付快照' : 'Delivery snapshot'} {deliveries.length - index}</strong><MatterTime value={delivery.deliveredAt} isZh={zh} /></header>
        <p>{delivery.summary}</p>
        <MatterEvidence i18n={i18n} owner={zh ? '交付快照' : 'Delivery snapshot'} refs={delivery.evidenceRefs ?? []}
          onOpen={ref => onEvidence(ref, undefined, task)} context={{ workspaceId, matterId: matter.matterId, task }} />
      </div>;
    })}
  </>;
}
