import { MatterEvidence, MatterSettledEvidence, matterEvidenceTask, type OpenMatterEvidence } from './MatterEvidence';
import { filterHumanTimelineEvidenceRefs } from './timelineEvidence';
import { DirectToolApprovalCards } from '../conversation/DirectToolApprovalCards';
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { projectInputWasReceived, type Matter, type MatterActivity, type MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { MatterObjects } from './MatterObjects';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import { BotInputDeliveryControl } from '../conversation/BotRecoveryControl';
import { suppressExecutionFailureBanner } from '../state/deliveryBanner';
import type { BotWorkIndex } from '../state/botWorkState';
import { MatterTime } from './MatterPrimitives';
import { createMatterOperationIds, matterDisplayTitle, matterRunKey, type useMatterDetail } from './matterState';
import { deriveMatterDisplayState, matterPresentation } from '../state/matterDisplayState';
import { matterCancelConfirmCopy, matterCancelReason, matterForceCloseReason, matterHasLiveRun, revisionOperationId, submitMatterRevision } from './collaboration';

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
  return Array.isArray(value) ? filterHumanTimelineEvidenceRefs(value.filter((ref): ref is string => typeof ref === 'string')) : [];
}

function settledTraceRun(found: MatterRun | undefined, target: Record<string, unknown>): MatterRun | undefined {
  if (found?.sessionId) return found;
  if (typeof target.sessionId !== 'string' || !target.sessionId) return;
  return {
    sessionId: target.sessionId,
    followUpEpoch: typeof target.followUpEpoch === 'number' ? target.followUpEpoch : 0,
    role: typeof target.role === 'string' ? target.role : 'worker',
    state: typeof target.state === 'string' ? target.state : 'settled',
    ...(typeof target.planId === 'string' ? { planId: target.planId } : {}),
  };
}

const milestoneKinds = new Set([
  'created', 'matter_created', 'matter_delivered', 'delivered', 'matter_reopened', 'reopened',
  'matter_cancelled', 'cancelled', 'matter_comment', 'comment', 'matter_thread_message', 'worker_coordination',
  'matter_reviewed', 'deliverable_linked', 'matter_force_closed', 'external_linked', 'matter_waiting', 'external_progress', 'brief_updated', 'status_changed', 'run_dispatch_rejected', 'run_settled',
]);

export function MatterDetailView({ workspaceId, matterId, focusDecision, dossier, diffPath, read, hidden, workIndex, i18n, isZh, botName, onOrigin, onRun, onEvidence, askCancelRef }: {
  workspaceId: string; matterId: string; focusDecision?: boolean;
  dossier?: 'report' | 'spec' | 'diff' | 'timeline'; diffPath?: string;
  read: MatterDetailRead; hidden: boolean;
  workIndex: BotWorkIndex; i18n: I18nRuntime; isZh: boolean; botName?: string;
  onOrigin?: (messageId: string, groupId?: string) => void;
  onRun: (run: MatterRun) => void; onEvidence: OpenMatterEvidence;
  askCancelRef?: { current: (() => void) | null };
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
  const [revisionOpen, setRevisionOpen] = useState(false);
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
  const presented = matter ? matterPresentation({ ...matter, runs: detail?.runs ?? [] }) : null;
  const botReview = presented?.display === 'review';
  const ownerWait = presented?.display === 'attention';
  const stalled = presented?.display === 'blocked' || presented?.display === 'verification_failed' || presented?.display === 'idle';
  const canCancel = Boolean(matter && (actions?.cancel ?? (matter.status !== 'cancelled' && !matter.cancelSettling)));
  useEffect(() => {
    if (!askCancelRef) return undefined;
    askCancelRef.current = canCancel ? () => setChange(current => current === 'cancel' ? null : 'cancel') : null;
    return () => { askCancelRef.current = null; };
  }, [askCancelRef, canCancel]);
  const statusAction = matter && (actions?.reopen ?? matter.status === 'delivered') ? 'reopen'
    : canCancel && !botReview && !ownerWait ? 'cancel' : null;
  async function closeNow() {
    if (!matter || submitLock.current) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    try {
      const preview = await clientApi.projectMatter({ method: 'close_preview', workspaceId, matterId });
      if (!preview.ok) { setError(preview.code); return; }
      const blockers = preview.closingBlockers ?? [];
      const version = { workspaceId, matterId, revision: preview.revision, briefRevision: preview.briefRevision, operationId: crypto.randomUUID() };
      const result = blockers.length
        ? await clientApi.projectMatter({ ...version, method: 'force_close', forceReason: matterForceCloseReason('', isZh) })
        : await clientApi.projectMatter({ ...version, method: 'close' });
      if (!result.ok) { setError(result.code); return; }
      setRevisionOpen(false);
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }
  async function rerun() {
    if (!matter || submitLock.current) return;
    submitLock.current = true;
    setBusy(true);
    try {
      await clientApi.projectAgentSubmitInput({
        workspaceId, matterId, inputId: crypto.randomUUID(), surface: 'desktop',
        text: isZh ? '请重新执行这项任务书。' : 'Please run this matter again.',
      });
    } finally { submitLock.current = false; setBusy(false); }
  }
  const refresh = () => { setError(''); void read.reload(); };
  const copy = error || read.error;
  return <main className="matter-detail" hidden={hidden} aria-label={target ?? (isZh ? '任务书' : 'Matter')}>
    {matter && change ? <MatterStatusConfirm kind={change} number={matter.number} live={matterHasLiveRun(detail?.runs ?? [])} isZh={isZh} busy={busy} onConfirm={() => void changeStatus()} onDismiss={() => setChange(null)} /> : null}
    <div ref={scroll} className="matter-detail-scroll">
      <div className="matter-detail-body">
        {copy ? <div className="matter-feedback" role="status">
          <span>{isZh ? '任务书操作未完成' : 'Matter operation incomplete'} ({copy})</span>
          <button className="matter-ghost" type="button" onClick={refresh}>{isZh ? '刷新' : 'Refresh'}</button>
        </div> : null}
        {detail && matter ? <>
          <MatterCover workspaceId={workspaceId} matter={matter} runs={detail.runs} botName={host} isZh={isZh} i18n={i18n} onOrigin={onOrigin}
            dossier={dossier} diffPath={diffPath} onRefresh={refresh} criteriaOpen={stalled}
            onEvidence={onEvidence} hideRevision={botReview || ownerWait}
            action={botReview ? <button type="button" className="matter-ledger-cancel" aria-expanded={revisionOpen} disabled={busy}
              onClick={() => setRevisionOpen(open => !open)}>{isZh ? '补充修改意见' : 'Add a revision note'}</button>
              : statusAction === 'cancel' ? <button type="button" className="matter-ledger-cancel" aria-expanded={change === 'cancel'} disabled={busy}
                onClick={() => setChange(current => current === 'cancel' ? null : 'cancel')}>
                <PeerIcon name="close" size={13} />{isZh ? '取消任务书' : 'Cancel matter'}
              </button>
              : statusAction === 'reopen' ? <button type="button" className="matter-ledger-cancel" disabled={busy}
                onClick={() => setChange('reopen')}>{isZh ? '重开' : 'Reopen'}</button> : null}
            createdAt={detail.activities.find(item => item.kind === 'created')?.createdAt}
            notice={<>
          {revisionOpen && (botReview || ownerWait) ? <MatterRevisionDrawer workspaceId={workspaceId} matterId={matterId} revision={matter.revision} isZh={isZh} owner={ownerWait} busy={busy} onClose={() => setRevisionOpen(false)} onAccepted={refresh} /> : null}
          {botReview ? <div className="matter-role-bar">
            <strong><PeerIcon name="clock" size={14} />{isZh ? `${host} 正在审阅报告与代码改动` : `${host} is reviewing the report and changes`}</strong>
            <span>{isZh ? '无需你手动验收，审阅通过后将自动结案并在主对话汇报（如需提前收口可在右上角菜单点击「提前标记完成」）' : 'You do not accept it by hand. It closes automatically after review, and the host reports back in the main chat.'}</span>
          </div> : null}
          {ownerWait ? <div className="matter-role-bar is-owner">
            <strong><PeerIcon name="warning" size={14} />{isZh ? `${host} 请你最终确认` : `${host} is asking you to confirm`}</strong>
            <span>{matter.waitingOn?.reason || matter.waiting?.reason || (isZh ? '请确认是否可以结案。' : 'Confirm whether this matter can close.')}</span>
            <div className="matter-role-actions">
              <button type="button" className="matter-role-go" disabled={busy} onClick={() => void closeNow()}>
                <PeerIcon name="check" size={13} />{isZh ? '确认完成并结案' : 'Confirm and close'}
              </button>
              <button type="button" className="matter-ledger-cancel" disabled={busy} onClick={() => setRevisionOpen(open => !open)}>
                {isZh ? '退回修改' : 'Send back'}
              </button>
            </div>
          </div> : null}
          {stalled ? <div className="matter-role-bar is-stalled">
            <div>
              <strong><PeerIcon name="warning" size={14} />{isZh ? '上次执行在确认完成前中断' : 'The last run stopped before completion'}</strong>
              <span>{isZh ? '尚未生成交付报告，可重新执行或直接取消任务书' : 'There is no delivery report yet. Run it again or cancel the matter.'}</span>
            </div>
            <button type="button" className="matter-role-go" disabled={busy} onClick={() => void rerun()}>{isZh ? '重新执行' : 'Run again'}</button>
          </div> : null}
          {stalled && detail.runs[0] ? <button type="button" className="matter-run-row" onClick={() => onRun(detail.runs[0])}>
            <span><b>{isZh ? '执行记录' : 'Run'}</b></span>
            <span>{isZh ? '查看现场' : 'Open the run'}<PeerIcon name="chevronRight" size={13} /></span>
          </button> : null}
            </>} />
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
            <BotInputDeliveryControl workspaceId={workspaceId} matterId={matterId}
              blocker={suppressExecutionFailureBanner(read.deliveryBlocker, read.messages) ? null : read.deliveryBlocker ?? null}
              i18n={i18n} reload={() => void read.reload()} />
            {read.pendingInputsErrorCode && <p role="status">{i18n.t('projectAgent.delivery.queueUnavailable')}</p>}
          </section>
          <details className="matter-fold matter-ledger-section matter-ledger-links">
            <summary><span className="matter-fold-label"><PeerIcon name="chevronRight" size={13} /><span>{isZh ? '执行信息与外链' : 'Run details and links'}</span></span></summary>
            <MatterLedgerControls key={matterId} workspaceId={workspaceId} matter={matter} runs={detail.runs}
              zh={isZh} onRefresh={() => void read.reload()} />
            <MatterObjects activityRefs={detail.activities.flatMap(references)} workspaceId={workspaceId} matter={matter} runs={detail.runs} workIndex={workIndex}
              onRun={run => {
                focusRestore.current = { run: matterRunKey(run), top: scroll.current?.scrollTop ?? 0 };
                onRun(run);
              }} onEvidence={onEvidence} i18n={i18n} loadMore={detail.nextRunOffset !== null ? () => void read.loadRuns() : undefined} />
          </details>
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
                const settledRun = kind === 'run_settled' ? settledTraceRun(run, target) : undefined;
                const coordinate = payload.exchangeKind === 'delivery' ? (isZh ? '决定已投递' : 'Decision delivered')
                  : payload.exchangeKind === 'parent_answer' ? (isZh ? '主持机器人已答复' : 'Host Bot answered') : undefined;
                return <li key={activity.activityId} data-matter-seq={activity.seq}>
                  <header><strong>{coordinate || `${label} · ${actor}`}</strong><MatterTime value={activity.createdAt} isZh={isZh} /></header>
                  {body && <p>{body}</p>}
                  {kind === 'run_settled' ? <MatterSettledEvidence i18n={i18n} owner={label} refs={references(activity)}
                    traceLabel={i18n.t('projectAgent.matter.viewExecutionTrace')} onTrace={settledRun ? () => onRun(settledRun) : undefined}
                    onOpen={ref => onEvidence(ref, turnId, task)} context={{ workspaceId, matterId, turnId, task }} />
                    : <MatterEvidence i18n={i18n} owner={label} refs={references(activity)} onOpen={ref => onEvidence(ref, turnId, task)}
                      context={{ workspaceId, matterId, turnId, task }} />}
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

function MatterCover({ workspaceId, matter, runs, botName, isZh, i18n, onOrigin, onEvidence, createdAt, action, criteriaOpen, hideRevision, notice, dossier, diffPath, onRefresh }: {
  workspaceId: string; matter: Matter; runs: readonly MatterRun[]; botName: string; isZh: boolean; i18n: I18nRuntime; createdAt?: string; action: React.ReactNode;
  criteriaOpen: boolean; hideRevision: boolean; notice?: ReactNode;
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
    {notice}
    <details className="matter-fold matter-ledger-section" open={criteriaOpen}>
      <summary>
        <span className="matter-fold-label"><PeerIcon name="chevronRight" size={13} /><span>{isZh ? '完成标准' : 'Done means'}</span></span>
        <span>{met} / {criteria.length} {isZh ? '已验' : 'verified'}</span>
      </summary>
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
    </details>
    <MatterDossier workspaceId={workspaceId} matter={matter} isZh={isZh} hideRevision={hideRevision}
      dossier={dossier} diffPath={diffPath} onRefresh={onRefresh} />
  </>;
}

function MatterRevisionDrawer({ workspaceId, matterId, revision, isZh, owner, busy, onClose, onAccepted }: {
  workspaceId: string; matterId: string; revision: number; isZh: boolean; owner: boolean; busy: boolean;
  onClose: () => void; onAccepted: () => void;
}) {
  const [body, setBody] = useState('');
  const [note, setNote] = useState('');
  const operation = useRef(revisionOperationId());
  const expected = useRef(revision);
  async function submit() {
    const text = body.trim();
    if (!text) return;
    const draft = { body: text, mustFix: [] as string[], operationId: operation.current, expectedRevision: expected.current };
    const result = await submitMatterRevision(async current => clientApi.projectMatter({
      method: 'request_revision', workspaceId, matterId,
      expectedRevision: current.expectedRevision, body: current.body, mustFix: current.mustFix, operationId: current.operationId,
    }), draft);
    if (result.status === 'accepted') {
      setBody('');
      operation.current = revisionOperationId();
      onAccepted();
      onClose();
      return;
    }
    if (result.status === 'conflict' && typeof result.revision === 'number') expected.current = result.revision;
    setNote(result.status === 'conflict' ? (isZh ? '任务书已更新，请再发送一次。' : 'The Matter changed. Send it again.') : result.code);
  }
  return <form className="matter-revision-drawer" onSubmit={event => { event.preventDefault(); void submit(); }}>
    <textarea value={body} maxLength={8000} aria-label={isZh ? '修改意见' : 'Revision note'}
      placeholder={owner
        ? (isZh ? '写下需要改的地方，提交后主持机器人会继续修改…' : 'Describe what should change…')
        : (isZh ? '如你也想插手提改动意见，直接输入并发送，原执行引擎会在同一工作树继续改…' : 'Add a note and the same engine will keep working in this tree…')}
      onChange={event => setBody(event.target.value)} />
    <div className="matter-revision-actions">
      <button type="button" className="matter-ledger-cancel" onClick={onClose}>{isZh ? '收起' : 'Close'}</button>
      <button type="submit" className="matter-role-go" disabled={busy || !body.trim()}>{owner ? (isZh ? '发回修改' : 'Send back') : (isZh ? '发送修改意见' : 'Send note')}</button>
    </div>
    {note ? <p role="status">{note}</p> : null}
  </form>;
}

function MatterStatusConfirm({ kind, number, live, isZh, busy, onConfirm, onDismiss }: {
  kind: 'reopen' | 'cancel'; number: number; live: boolean; isZh: boolean; busy: boolean;
  onConfirm: () => void; onDismiss: () => void;
}) {
  const copy = kind === 'cancel'
    ? matterCancelConfirmCopy(number, live, isZh)
    : { title: isZh ? `确认重开任务书 #${number}？` : `Reopen matter #${number}?`, detail: isZh ? '无需填写理由' : 'No reason is required.' };
  return <div className="matter-status-confirm" role="group" aria-label={copy.title}>
    <div>
      <p>{copy.title}</p>
      <small>{copy.detail}</small>
    </div>
    <div className="matter-status-confirm-actions">
      <button type="button" className="matter-status-confirm-back" disabled={busy} onClick={onDismiss}>{isZh ? '返回' : 'Back'}</button>
      <button type="button" className="matter-status-confirm-go" disabled={busy} onClick={onConfirm}>
        {kind === 'cancel' ? (isZh ? '确认取消' : 'Confirm cancel') : (isZh ? '确认重开' : 'Confirm reopen')}
      </button>
    </div>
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
    {matter.waiting && status !== 'attention' && matter.waiting.source.ref !== matter.needsYouDecision?.requestId && <div className="matter-ledger-banner" data-tone="wait">
      <strong>{zh ? '等待中' : 'Waiting'}</strong><p>{matter.waiting.reason}</p>
    </div>}
    {status !== 'delivered' && reasons.length > 0 && <div className="matter-ledger-banner" data-tone="warning" role="status">
      <strong>{zh ? '结项前待核对' : 'Before closing'}</strong>
      {reasons.map(reason => <p key={reason}>{reason}</p>)}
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
