import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { conversationStore } from '../../chat/state/conversationStore';
import { worktreeGateReason, type MatterPresentationV1, type MatterRun, type WorkSession } from '@peer-agent/protocol';
import { subscribeVisibleClock } from '../../app/state/visibleClock';
import { clientApi } from '../../clientApi';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { formatDuration } from '../state/taskExecutionDuration';
import { readMatterArtifact } from './collaboration';
import '../styles/finalization.css';

export function WorkerProgress({ value, zh, conversationId }: { conversationId?: string | null; value: NonNullable<WorkSession['workerPhase']>; zh: boolean }) {
  const subscribe = useCallback((notify: () => void) =>
    conversationId ? conversationStore.subscribe(conversationId, notify) : () => {}, [conversationId]);
  const read = () => !!conversationId && conversationStore.displaysWorkerPhase(conversationId, value.phase);
  if (useSyncExternalStore(subscribe, read, read)) return null;
  const label = value.phase === 'waiting_headers' ? (zh ? '等待模型响应…' : 'Waiting for model…')
    : value.phase === 'retrying_backoff' ? (zh ? `${value.timeout ? '模型响应超时' : '模型请求中断'}，正在第 ${value.attempt - 1} 次重试…` : `Retrying model request (${value.attempt - 1})…`)
      : value.phase === 'executing_tool' ? (zh ? '正在执行工具…' : 'Running tool…')
        : value.phase === 'settling' ? (zh ? '正在保存交付报告…' : 'Saving delivery report…')
          : zh ? '正在生成回复与报告…' : 'Generating reply and report…';
  const progress = value.phase === 'streaming' && (value.chars > 0
    ? `${zh ? '已接收 ' : ''}${value.chars.toLocaleString('en-US')}${zh ? ' 字' : ' characters'} · `
    : zh ? '已耗时 ' : 'Elapsed ');
  const streamElapsed = value.phase === 'streaming'
    ? formatDuration(Math.max(1, value.elapsedMs), zh ? 'zh-CN' : 'en-US')
    : null;
  return <div className="worker-progress" role="status">
    {label}
    {value.phase === 'streaming' && streamElapsed && <span>{progress}{streamElapsed}</span>}
  </div>;
}

function verificationReason(run: MatterRun, zh: boolean, presentation?: MatterPresentationV1) {
  if (presentation) {
    return presentation.detailLine?.[zh ? 'zh' : 'en'] ?? '';
  }
  const gate = run.verificationV2?.deterministic_gate;
  if (gate?.state !== 'blocked') return '';
  const reasons: Record<string, string> = zh ? {
    no_code_changes: '本次未产生代码提交（托管工作树干净，与基线一致）。请确认是否需要继续修改代码。',
    dirty_worktree: '托管工作树有未提交的改动，请确认继续提交、关闭或重跑处理。',
    invalid_worktree_binding: '托管工作树缺失或绑定不匹配，请检查仓库、分支和基线。',
    invalid_or_dirty_commit: '无法确认有效提交，请检查提交记录和托管工作树。',
    invalid_report: '报告未完整保存或无效，请检查交付内容。',
    commit_mismatch: '声明的提交与托管工作树当前 HEAD 不一致。',
    host_diff_mismatch: '宿主记录的代码差异与托管工作树提交不一致。',
  } : {
    no_code_changes: 'No code commit was created (managed worktree is clean and matches baseline).',
    dirty_worktree: 'Managed worktree has uncommitted changes. Commit, dismiss, or rerun.',
    invalid_worktree_binding: 'Check the managed worktree, repository, branch, and baseline.',
    invalid_or_dirty_commit: 'Could not confirm a valid commit. Check commit history and managed worktree.',
    invalid_report: 'Report is missing or incomplete. Check the delivered content.',
    commit_mismatch: 'Declared commit does not match the managed worktree HEAD.',
    host_diff_mismatch: 'Host diff does not match the managed worktree commit.',
  };
  const code = worktreeGateReason(gate.codes[0], run.git) ?? gate.codes[0];
  return reasons[code] ?? (zh ? '交付事实待确认，请检查托管工作树与报告状态。' : 'Delivery facts need attention. Check the managed worktree and report.');
}

function FollowUpProgress({ state, zh }: {
  state: Extract<NonNullable<MatterRun['finalizationState']>, { kind: 'queued' | 'running' }>;
  zh: boolean;
}) {
  const running = state.kind === 'running';
  const at = running ? Date.parse(state.startedAt ?? '') : state.nextAttemptAt;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!at || !Number.isFinite(at)) return;
    return subscribeVisibleClock(time => {
      setNow(time);
      if (!running && time >= at) return null;
      return 1000 - ((time - at) % 1000 + 1000) % 1000;
    });
  }, [at, running]);
  if (running) {
    const elapsed = at && now >= at ? formatDuration(Math.max(1, now - at), zh ? 'zh-CN' : 'en-US') : null;
    return <strong><span className="matter-review-pulse" aria-hidden="true" /> {zh ? '主机器人正在收尾中…' : 'Bot follow-up in progress…'}
      {elapsed !== null && (zh ? ` · 已用 ${elapsed}` : ` · ${elapsed} elapsed`)}</strong>;
  }
  if (!state.attempts) return <strong>{zh ? '已排队，等待主机器人收尾…' : 'Queued for bot follow-up…'}</strong>;
  const seconds = at && at > now ? Math.ceil((at - now) / 1000) : 0;
  const countdown = seconds ? (zh ? `，${seconds} 秒后重试` : `, retry in ${seconds}s`) : '';
  const reason = state.lastErrorCode === 'model_timeout' ? (zh ? '上次响应超时' : 'Previous response timed out')
    : state.lastErrorCode === 'model_transport_failed' ? (zh ? '上次连接中断' : 'Previous connection interrupted')
      : zh ? '上次收尾未完成' : 'Previous follow-up failed';
  return <strong>{zh ? `已排队，等待自动重试（第 ${state.attempts}/3 次失败${countdown}）`
    : `Queued for retry (attempt ${state.attempts}/3 failed${countdown})`} · {reason}</strong>;
}

export function Finalization({ run, workspaceId, matterId, zh, presentation, omitPresentationDetail = false, refresh, onReply, onBusy, rerunQueued, disabled }: {
  onReply?: (id: string) => void; onBusy?: (busy: boolean) => void; rerunQueued?: boolean; disabled?: boolean;
  run: MatterRun; workspaceId: string; matterId: string; zh: boolean; presentation?: MatterPresentationV1; omitPresentationDetail?: boolean; refresh?: () => void;
}) {
  const state = run.finalizationState;
  const wake = state?.kind === 'exhausted' ? state : state ? undefined : run.exhaustedWake;
  const [submitting, setSubmitting] = useState(false);
  const [claimed, setClaimed] = useState<number>();
  const notifying = submitting || (claimed !== undefined && claimed === wake?.manualRetries);
  useEffect(() => {
    onBusy?.(notifying);
    return () => onBusy?.(false);
  }, [notifying, onBusy]);
  const [reading, setReading] = useState(false);
  const [report, setReport] = useState('');
  const [error, setError] = useState('');
  const reason = omitPresentationDetail ? '' : verificationReason(run, zh, presentation);
  const valid = run.verificationV2?.delivery_validity === 'valid' || run.deliveryValidity === 'valid';
  const path = run.reportPath || (valid && run.sessionId ? `runs/${run.sessionId}/report.md` : undefined);
  const showSuperseded = state?.kind === 'superseded'
    && !(presentation?.phase === 'cancelled' && !state.latestHostStatus && !state.latestFailureCode);
  const hasStatusBlock = Boolean(
    state?.kind === 'queued'
    || state?.kind === 'running'
    || state?.kind === 'completed'
    || showSuperseded
    || (notifying && !submitting),
  );
  if (!hasStatusBlock && !wake && !reason && !path) return null;

  async function retry() {
    if (!wake?.canRetry || notifying || rerunQueued || disabled) return;
    setSubmitting(true);
    setError('');
    const { sessionId, followUpEpoch, resultRevision, outboxId, manualRetries } = wake;
    try {
      const result = await clientApi.projectMatter({ method: 'retry_finalization', workspaceId, matterId, operationId: crypto.randomUUID(),
        sessionId, followUpEpoch, resultRevision, outboxId, manualRetries });
      if (!result.ok) throw Error();
      if (result.claimed) setClaimed(manualRetries);
      else if (result.conflict === 'pending_thread_input') setError(zh ? '当前任务书已有排队中的重新执行请求，请等待新执行启动' : 'A task input is queued. Wait for it to start.');
      else setError(zh ? '任务状态已更新，请刷新查看。' : 'Task changed. Refresh to check its status.');
      refresh?.();
    } catch {
      setError(zh ? '未能通知主机器人，请稍后重试。' : 'Could not notify the bot. Try again.');
    } finally { setSubmitting(false); }
  }

  async function openReport() {
    if (!path || reading) return;
    if (report) { setReport(''); return; }
    setReading(true);
    setError('');
    try {
      const file = await readMatterArtifact((offset, maxBytes) => clientApi.projectMatter({
        method: 'read_artifact', workspaceId, matterId, relativePath: path, offset, maxBytes,
      }), Number.MAX_SAFE_INTEGER);
      if (!file.text) throw Error();
      const notice = zh ? '（报告内容较长，仅展示前段）' : '(Showing the first part of this long report.)';
      setReport(file.truncated ? `${file.text}\n\n${notice}` : file.text);
    } catch {
      setError(zh ? '暂时无法读取报告，请重试。' : 'Could not read the report. Try again.');
    } finally { setReading(false); }
  }

  const failure = wake?.lastErrorCode === 'model_timeout' ? (zh ? '主机器人收尾响应超时' : 'Bot response timed out')
    : wake?.lastErrorCode === 'model_transport_failed' ? (zh ? '主机器人连接中断' : 'Bot connection interrupted')
      : zh ? '主机器人未能完成收尾' : 'Bot follow-up failed';
  return <section className="matter-finalization">
    {reason && <div>{reason}</div>}
    <div role="status" aria-live="polite">
      {state?.kind === 'queued' || state?.kind === 'running' ? <FollowUpProgress state={state} zh={zh} />
        : notifying && !submitting && <strong>{zh ? '已排队，等待主机器人收尾…' : 'Queued for bot follow-up…'}</strong>}
      {state?.kind === 'completed' && <><strong>{zh ? '主机器人已完成收尾' : 'Bot follow-up complete'}</strong><div className="projection-summary"><MarkdownMessage content={state.summary} /></div></>}
      {showSuperseded && state?.kind === 'superseded' && <strong>{zh ? '已有新执行接替' : 'Replaced by a new run'}
        {state.latestFailureCode === 'coordination_binding_invalid' ? (zh ? ' · 最新执行异常：任务协调会话绑定异常' : ' · Invalid coordination conversation')
          : state.latestHostStatus === 'failed' ? (zh ? ' · 最新执行失败' : ' · Latest run failed') : null}</strong>}
    </div>
    {wake && !notifying && <div><strong>{zh ? '验收唤醒异常' : 'Follow-up interrupted'}</strong> · {failure}{wake.attempts > 0 && (zh ? `（已尝试 ${wake.attempts} 次）` : ` (${wake.attempts} attempts)`)}</div>}
    {wake && rerunQueued && !error && <div role="status">{zh ? '当前任务书已有排队中的重新执行请求，请等待新执行启动' : 'A task input is queued. Wait for it to start.'}</div>}
    <div className="matter-finalization-actions">
      {state?.kind === 'completed' && onReply && <button type="button" onClick={() => onReply(state.replyMessageId)}>
        {zh ? '查看收尾回复' : 'View follow-up reply'}
      </button>}
      {wake?.canRetry && <button type="button" disabled={notifying || rerunQueued || disabled} data-matter-action="retry" onClick={() => void retry()}>
        {notifying ? (zh ? '正在通知主机器人…' : 'Notifying bot…') : (zh ? '重试收尾（保留现有报告）' : 'Retry follow-up')}
      </button>}
      {path && <button type="button" className="report-link" disabled={reading} aria-expanded={Boolean(report)} onClick={() => void openReport()}>
        {zh ? '完整报告（report.md）' : 'Full report (report.md)'}
      </button>}
      {path && <span>{zh ? '已保存' : 'Saved'}</span>}
    </div>
    {error && <div role="status">{error}</div>}
    {report && <pre tabIndex={0}>{report}</pre>}
  </section>;
}
