import { useState } from 'react';
import { worktreeGateReason, type MatterRun, type WorkSession } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { readMatterArtifact } from './collaboration';
import '../styles/finalization.css';

export function WorkerProgress({ value, zh }: { value: NonNullable<WorkSession['workerPhase']>; zh: boolean }) {
  const label = value.phase === 'waiting_headers' ? (zh ? '等待模型响应…' : 'Waiting for model…')
    : value.phase === 'retrying_backoff' ? (zh ? `${value.timeout ? '模型响应超时' : '模型请求中断'}，正在第 ${value.attempt - 1} 次重试…` : `Retrying model request (${value.attempt - 1})…`)
      : value.phase === 'executing_tool' ? (zh ? '正在执行工具…' : 'Running tool…')
        : value.phase === 'settling' ? (zh ? '正在写入报告并核验…' : 'Saving and verifying report…')
          : zh ? '正在生成回复与报告…' : 'Generating reply and report…';
  const progress = value.phase === 'streaming' && (value.chars > 0
    ? `${zh ? '已接收 ' : ''}${value.chars.toLocaleString('en-US')}${zh ? ' 字' : ' characters'} · `
    : zh ? '已耗时 ' : 'Elapsed ');
  return <div className="worker-progress" role="status">
    {label}
    {value.phase === 'streaming' && <span>{progress}{Math.floor(value.elapsedMs / 1000)}s</span>}
  </div>;
}

function verificationReason(run: MatterRun, zh: boolean) {
  const gate = run.verificationV2?.deterministic_gate;
  if (gate?.state !== 'blocked') return '';
  const reasons: Record<string, string> = zh ? {
    no_code_changes: '本次未产生代码提交（工作树干净，与基线一致）。请确认是否需要继续修改代码。',
    dirty_worktree: '工作树仍有未提交的改动。请检查改动后再核验。',
    invalid_worktree_binding: '工作树缺失或绑定不匹配。请检查仓库、分支和基线。',
    invalid_or_dirty_commit: '无法确认有效提交。请检查提交记录和工作树。',
    invalid_report: '报告缺失或无效。请检查交付内容。',
  } : {
    no_code_changes: 'No commit was created. The clean worktree matches the baseline.',
    dirty_worktree: 'Review uncommitted changes before verification.',
    invalid_worktree_binding: 'Check the worktree, repository, branch and baseline.',
  };
  const code = worktreeGateReason(gate.codes[0], run.git) ?? gate.codes[0];
  return (zh ? '核验未通过：' : 'Verification blocked. ') + (reasons[code] ?? (zh ? '请检查验收条件和证据。' : 'Check criteria and evidence.'));
}

export function Finalization({ run, workspaceId, matterId, zh, refresh }: {
  run: MatterRun; workspaceId: string; matterId: string; zh: boolean; refresh?: () => void;
}) {
  const wake = run.exhaustedWake;
  const [submitting, setSubmitting] = useState(false);
  const [claimed, setClaimed] = useState<number>();
  const notifying = submitting || (claimed !== undefined && claimed === wake?.manualRetries);
  const [reading, setReading] = useState(false);
  const [report, setReport] = useState('');
  const [error, setError] = useState('');
  const reason = verificationReason(run, zh);
  const valid = run.verificationV2?.delivery_validity === 'valid' || run.deliveryValidity === 'valid';
  const path = run.reportPath || (valid && run.sessionId ? `runs/${run.sessionId}/report.md` : undefined);
  if (!wake && !reason) return null;

  async function retry() {
    if (!wake?.canRetry || submitting) return;
    setSubmitting(true);
    setError('');
    const { sessionId, followUpEpoch, resultRevision, outboxId, manualRetries } = wake;
    try {
      const result = await clientApi.projectMatter({ method: 'retry_finalization', workspaceId, matterId, operationId: crypto.randomUUID(),
        sessionId, followUpEpoch, resultRevision, outboxId, manualRetries });
      if (!result.ok) throw Error();
      if (result.claimed) setClaimed(manualRetries);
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
    {wake && <div><strong>{zh ? '验收唤醒异常' : 'Follow-up interrupted'}</strong> · {failure}{zh ? `（已尝试 ${wake.attempts} 次）` : ` (${wake.attempts} attempts)`}</div>}
    <div className="matter-finalization-actions">
      {wake?.canRetry && <button type="button" disabled={notifying} onClick={() => void retry()}>
        {notifying ? (zh ? '正在通知主机器人…' : 'Notifying bot…') : (zh ? '重试收尾' : 'Retry follow-up')}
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
