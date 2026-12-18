import { createI18n } from '@peer-agent/i18n';
import type {
  MatterActivity,
  MatterArtifactRead,
  MatterCollaborationEvent,
  MatterResult,
  MatterRevisionReceipt,
  MatterRun,
  WorkerEvent,
} from '@peer-agent/protocol';
import { filterHumanTimelineEvidenceRefs } from './timelineEvidence.ts';

/** Documents inside this budget are read to the end. Larger files keep an explicit remainder. */
export const MATTER_ARTIFACT_BUDGET = 256 * 1024;
const ARTIFACT_PAGE = 64 * 1024;

export type ArtifactText = {
  readonly relativePath: string;
  readonly text: string;
  readonly totalBytes: number;
  readonly sha256: string | null;
  readonly truncated: boolean;
};

type ArtifactResult = MatterResult<'read_artifact'> | (MatterArtifactRead & { ok: true; version: 1 });

export async function readMatterArtifact(
  read: (offset: number, maxBytes: number) => Promise<ArtifactResult>,
  budget = MATTER_ARTIFACT_BUDGET,
): Promise<ArtifactText> {
  let offset = 0;
  let text = '';
  let relativePath = '';
  let totalBytes = 0;
  let sha256: string | null = null;
  let truncated = false;
  while (byteLength(text) < budget) {
    const page = await read(offset, Math.min(ARTIFACT_PAGE, budget - byteLength(text)));
    if (!page.ok) throw Error(page.code);
    relativePath = page.relativePath;
    totalBytes = page.totalBytes;
    sha256 = page.sha256 ?? sha256;
    const chunk = page.text ?? '';
    text += chunk;
    const next = page.offset + byteLength(chunk);
    truncated = page.truncated;
    if (!truncated || next <= offset || chunk.length === 0) break;
    offset = next;
  }
  return {
    relativePath,
    text,
    totalBytes,
    sha256,
    truncated: truncated && byteLength(text) < totalBytes,
  };
}

export function mergeMatterEvents<T extends { readonly seq: number }>(
  current: readonly T[],
  incoming: readonly T[],
): T[] {
  const bySequence = new Map(current.map(event => [event.seq, event]));
  for (const event of incoming) bySequence.set(event.seq, event);
  return [...bySequence.values()].sort((left, right) => left.seq - right.seq);
}

export type RevisionDraft = {
  readonly body: string;
  readonly mustFix: readonly string[];
  readonly operationId: string;
  readonly expectedRevision: number;
};

export type RevisionSubmit =
  | { readonly status: 'accepted'; readonly receipt: MatterRevisionReceipt & { ok: true }; readonly draft: RevisionDraft }
  | { readonly status: 'conflict'; readonly revision?: number; readonly draft: RevisionDraft }
  | { readonly status: 'rejected'; readonly code: string; readonly draft: RevisionDraft };

export async function submitMatterRevision(
  call: (draft: RevisionDraft) => Promise<MatterResult<'request_revision'>>,
  draft: RevisionDraft,
): Promise<RevisionSubmit> {
  const result = await call(draft);
  if (result.ok) return { status: 'accepted', receipt: result, draft };
  if (result.code === 'REVISION_CONFLICT') {
    return { status: 'conflict', revision: result.revision, draft };
  }
  return { status: 'rejected', code: result.code, draft };
}

export function revisionOperationId(): string {
  return `rev-${crypto.randomUUID()}`;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '';
  if (bytes < 1024) return `${bytes} B`;
  const kilobytes = bytes / 1024;
  return `${kilobytes >= 10 ? Math.round(kilobytes) : kilobytes.toFixed(1)} KB`;
}

export type DiffLine = { readonly kind: 'add' | 'del' | 'meta' | 'context'; readonly text: string };
export type DiffFileView = {
  readonly path: string;
  readonly status: string;
  readonly insertions?: number;
  readonly deletions?: number;
  readonly previousPath?: string;
  readonly patch?: string;
};

export function parseDiffDocument(raw: string): {
  readonly diffStatus: string;
  readonly truncated: boolean;
  readonly files: readonly DiffFileView[];
} {
  try {
    const value = JSON.parse(raw) as {
      diffStatus?: string;
      truncated?: boolean;
      files?: readonly {
        path?: string;
        status?: string;
        insertions?: number;
        deletions?: number;
        previousPath?: string;
        patch?: string;
      }[];
    };
    const files = (value.files ?? []).flatMap(file => file.path
      ? [{
        path: file.path,
        status: file.status || 'M',
        insertions: file.insertions,
        deletions: file.deletions,
        previousPath: file.previousPath,
        patch: file.patch,
      }] : []);
    return { diffStatus: value.diffStatus || 'ready', truncated: value.truncated === true, files };
  } catch {
    return { diffStatus: 'unavailable', truncated: false, files: [] };
  }
}

/** Historical report chips win until the reader picks the current report or spec. */
export function resolveReportPath(input: {
  readonly source: 'report' | 'spec';
  readonly reportPath?: string;
  readonly latestReport?: string;
  readonly spec?: string;
}): string {
  if (input.source === 'spec') return input.spec || 'spec.md';
  if (input.reportPath && !input.reportPath.endsWith('diff.json')) return input.reportPath;
  return input.latestReport || 'report.md';
}

export type DossierTab = 'report' | 'spec' | 'diff' | 'timeline';

export function resolveDossierTab(dossier?: DossierTab): DossierTab {
  if (dossier === 'spec' || dossier === 'diff' || dossier === 'timeline' || dossier === 'report') return dossier;
  return 'report';
}

export function openTimelineArtifact(path: string): {
  readonly tab: 'report' | 'spec' | 'diff';
  readonly source?: 'report' | 'spec';
  readonly reportPath?: string;
  readonly diffPath?: string;
} {
  if (path.endsWith('diff.json')) return { tab: 'diff', diffPath: path };
  if (path.endsWith('spec.md')) return { tab: 'spec', source: 'spec' };
  return { tab: 'report', source: 'report', reportPath: path };
}

export function diffLinePrefix(kind: DiffLine['kind']): string {
  if (kind === 'add') return '+ ';
  if (kind === 'del') return '- ';
  if (kind === 'context') return '  ';
  return '';
}

export function diffLines(patch: string): DiffLine[] {
  return patch.split('\n').filter(line => line.length > 0).map(line => {
    if (line.startsWith('@@') || line.startsWith('diff ') || line.startsWith('index ') || line.startsWith('---') || line.startsWith('+++')) {
      return { kind: 'meta', text: line };
    }
    if (line.startsWith('+')) return { kind: 'add', text: line.slice(1) };
    if (line.startsWith('-')) return { kind: 'del', text: line.slice(1) };
    return { kind: 'context', text: line.startsWith(' ') ? line.slice(1) : line };
  });
}

export function eventRoleLabel(role: string, isZh: boolean): string {
  const labels: Record<string, readonly [string, string]> = {
    owner: ['你', 'You'],
    parent_bot: ['主 Bot', 'Main Bot'],
    worker: ['执行引擎', 'Worker'],
    host: ['系统', 'System'],
    system: ['系统', 'System'],
  };
  const known = labels[role];
  return known ? known[isZh ? 0 : 1] : (isZh ? '系统' : 'System');
}

export function eventKindLabel(kind: string, isZh: boolean): string {
  const labels: Record<string, readonly [string, string]> = {
    run_started: ['开始执行', 'Run started'],
    progress: ['进展', 'Progress'],
    question: ['提问', 'Question'],
    reply: ['回复', 'Reply'],
    needs_you: ['需要你决定', 'Needs you'],
    owner_reply: ['你的回复', 'Your reply'],
    submission: ['提交结果', 'Submission'],
    revision_request: ['同帖追改', 'Revision'],
    handoff_run: ['交接执行', 'Handoff'],
    resolution: ['结项', 'Resolution'],
  };
  return labels[kind]?.[isZh ? 0 : 1] ?? (isZh ? '记录' : 'Note');
}

export function mustFixItems(event: Pick<MatterCollaborationEvent, 'payload'>): string[] {
  const value = event.payload?.mustFix;
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string' && item.trim().length > 0) : [];
}

function byteLength(value: string): number {
  return new TextEncoder().encode(value).byteLength;
}

/** A blank desktop cancel is one step. The host stores this when the reason is empty. */
export function matterCancelReason(reason: string, isZh: boolean): string {
  const trimmed = reason.trim();
  if (trimmed) return trimmed;
  return isZh ? '用户手动取消' : 'Cancelled by user';
}

const LIVE_RUN_STATES = new Set(['queued', 'running', 'waiting', 'stopping']);

export function matterHasLiveRun(runs: readonly { readonly state?: string | null; readonly hostStatus?: string | null }[]): boolean {
  return runs.some(run => run.hostStatus === 'running' || LIVE_RUN_STATES.has(run.state ?? ''));
}

export function matterCancelConfirmCopy(number: number, _live: boolean, isZh: boolean): { readonly title: string; readonly detail: string } {
  return isZh
    ? { title: `确认取消任务书 #${number}？`, detail: '将立即移入历史归档，无需填写理由' }
    : { title: `Cancel matter #${number}?`, detail: 'It moves to history. No reason is required.' };
}

export function matterForceCloseReason(reason: string, isZh: boolean): string {
  const trimmed = reason.trim();
  if (trimmed) return trimmed;
  return isZh ? '用户手动结案' : 'Closed by user';
}

export function canQuickCancelMatter(matter: { readonly status: string; readonly cancelSettling?: boolean }): boolean {
  return matter.status !== 'delivered' && matter.status !== 'cancelled' && matter.cancelSettling !== true;
}

export function matterQuickCancelRequest(input: {
  readonly workspaceId: string;
  readonly matterId: string;
  readonly revision: number;
  readonly briefRevision?: number;
  readonly reason: string;
  readonly isZh: boolean;
  readonly operationId: string;
}) {
  return {
    method: 'cancel' as const,
    workspaceId: input.workspaceId,
    matterId: input.matterId,
    revision: input.revision,
    ...(typeof input.briefRevision === 'number' ? { briefRevision: input.briefRevision } : {}),
    reason: matterCancelReason(input.reason, input.isZh),
    operationId: input.operationId,
  };
}

export type ArtifactPointer = { readonly relativePath?: string | null } | null | undefined;

export function matterDossierVisible(matter: {
  readonly latestReportArtifact?: unknown;
  readonly specArtifact?: unknown;
  readonly latestDiffArtifact?: unknown;
  readonly latestSeq?: number | null;
}): boolean {
  return Boolean(matter.latestReportArtifact || matter.specArtifact || matter.latestDiffArtifact || (matter.latestSeq ?? 0) > 0);
}

export function matterRevisionVisible(matter: {
  readonly latestReportArtifact?: unknown;
  readonly lifecycleState?: string | null;
}): boolean {
  return Boolean(matter.latestReportArtifact) || matter.lifecycleState === 'in_review';
}

/** Read a report only when a pointer or an explicit timeline path exists. */
export function reportReadTarget(input: {
  readonly source: 'report' | 'spec';
  readonly reportPath?: string;
  readonly specArtifact?: ArtifactPointer;
  readonly latestReportArtifact?: ArtifactPointer;
}): { readonly read: string } | { readonly empty: 'report' | 'spec' } {
  if (input.source === 'spec') {
    const path = input.specArtifact?.relativePath;
    return path ? { read: path } : { empty: 'spec' };
  }
  if (input.reportPath && !input.reportPath.endsWith('diff.json')) return { read: input.reportPath };
  const path = input.latestReportArtifact?.relativePath;
  return path ? { read: path } : { empty: 'report' };
}

export function diffArtifactPath(input: {
  readonly explicitPath?: string;
  readonly latestDiffArtifact?: ArtifactPointer;
}): string | null {
  if (input.explicitPath?.endsWith('diff.json')) return input.explicitPath;
  return input.latestDiffArtifact?.relativePath || null;
}

export function diffSummaryReadable(summary: { readonly diffStatus?: string; readonly filesChanged?: number } | null | undefined): boolean {
  if (!summary) return false;
  return summary.diffStatus === 'ready' || summary.diffStatus === 'ok' || (summary.filesChanged ?? 0) > 0;
}

export function artifactEmptyCopy(kind: 'report' | 'spec' | 'diff', isZh: boolean): string {
  if (kind === 'spec') return isZh ? '本次任务未单独生成规格文档。' : 'This matter has no separate specification.';
  if (kind === 'diff') return isZh ? '本次任务暂无代码改动记录。' : 'This matter has no recorded code changes.';
  return isZh ? '本次任务尚未生成交付报告。' : 'This matter has no delivery report yet.';
}

/** `NOT_FOUND` becomes the empty copy. Other codes stay with the caller. */
export function artifactFailureCopy(code: string, kind: 'report' | 'spec' | 'diff', isZh: boolean): string | null {
  if (code !== 'NOT_FOUND' && !code.endsWith('NOT_FOUND')) return null;
  return artifactEmptyCopy(kind, isZh);
}

export const MATTER_MILESTONE_ACTIVITY_KINDS = new Set([
  'created', 'matter_created', 'matter_delivered', 'delivered', 'matter_reopened', 'reopened',
  'matter_cancelled', 'cancelled', 'matter_comment', 'comment', 'matter_thread_message', 'worker_coordination',
  'matter_reviewed', 'deliverable_linked', 'matter_force_closed', 'external_linked', 'matter_waiting',
  'external_progress', 'brief_updated', 'status_changed', 'run_dispatch_rejected', 'run_settled',
]);

const PROTECTED_ACTIVITY_KINDS = new Set([
  'created', 'matter_created', 'delivered', 'matter_delivered', 'cancelled', 'matter_cancelled',
  'reopened', 'matter_reopened', 'run_settled', 'run_dispatch_rejected', 'matter_force_closed',
]);

const ACTIVITY_LABELS: Record<string, readonly [string, string]> = {
  matter_created: ['建立任务书', 'Matter created'],
  matter_delivered: ['验收结项', 'Delivered'],
  matter_reopened: ['重开任务书', 'Reopened'],
  matter_cancelled: ['取消任务书', 'Cancelled'],
  matter_comment: ['静默备注', 'Silent note'],
  matter_thread_message: ['会话消息', 'Thread message'],
  worker_coordination: ['协同记录', 'Coordination'],
  matter_reviewed: ['验收记录', 'Reviewed'],
  deliverable_linked: ['关联交付物', 'Deliverable linked'],
  created: ['建立任务书', 'Matter created'],
  updated: ['更新任务书', 'Matter updated'],
  brief_updated: ['更新约定', 'Brief updated'],
  status_changed: ['更新状态', 'Status updated'],
  run_dispatched: ['派发执行', 'Run dispatched'],
  run_dispatch_rejected: ['派发被拒绝', 'Dispatch rejected'],
  run_settled: ['执行已结算', 'Run settled'],
  decision_asked: ['请求决定', 'Decision requested'],
  decision_answered: ['已决定', 'Decision answered'],
  comment: ['评论', 'Comment'],
  matter_force_closed: ['强制结案', 'Force closed'],
  external_linked: ['关联外链', 'External link added'],
  matter_waiting: ['更新等待状态', 'Waiting updated'],
  external_progress: ['外部引擎提报', 'External progress'],
  delivered: ['已交付', 'Delivered'],
  reopened: ['重开任务书', 'Reopened'],
  cancelled: ['取消任务书', 'Cancelled'],
  session_claimed: ['认领旧会话', 'Session claimed'],
};

const ACTOR_LABELS: Record<string, readonly [string, string]> = {
  user: ['你', 'You'],
  owner: ['你', 'You'],
  main_bot: ['主机器人', 'Main Bot'],
  parent_bot: ['主机器人', 'Main Bot'],
  host: ['执行端', 'Host'],
  worker: ['协作助手', 'Worker'],
  system: ['系统', 'System'],
};

const STATUS_LABELS: Record<string, readonly [string, string]> = {
  pending: ['待处理', 'Pending'],
  queued: ['排队中', 'Queued'],
  in_progress: ['推进中', 'In progress'],
  working: ['推进中', 'In progress'],
  running: ['推进中', 'In progress'],
  verifying: ['核验中', 'Verifying'],
  stopping: ['停止中', 'Stopping'],
  waiting: ['等待中', 'Waiting'],
  waiting_input: ['等待补充', 'Waiting input'],
  waiting_user: ['等待你回复', 'Waiting for you'],
  waiting_agent: ['等待主 Bot', 'Waiting for Bot'],
  awaiting_approval: ['等待审批', 'Awaiting approval'],
  paused: ['已暂停', 'Paused'],
  in_review: ['待验收', 'In review'],
  review: ['待验收', 'In review'],
  result_ready: ['结果就绪', 'Result ready'],
  accepted: ['已验收', 'Accepted'],
  settled: ['已结束', 'Settled'],
  delivered: ['已交付', 'Delivered'],
  done: ['已交付', 'Done'],
  succeeded: ['已完成', 'Succeeded'],
  completed: ['已完成', 'Completed'],
  cancelled: ['已取消', 'Cancelled'],
  canceled: ['已取消', 'Cancelled'],
  superseded: ['已被替代', 'Superseded'],
  failed: ['执行失败', 'Failed'],
  verification_failed: ['核验未通过', 'Verification failed'],
  interrupted: ['执行中断', 'Interrupted'],
  awaiting_outcome: ['结果待核对', 'Outcome unconfirmed'],
  unknown: ['结果待核对', 'Outcome unconfirmed'],
  blocked: ['执行受阻', 'Blocked'],
  attention: ['需你处理', 'Needs attention'],
  idle: ['已停稳', 'Idle'],
};

const HIGHLIGHT_STATUSES = new Set(['failed', 'verification_failed', 'blocked', 'cancelled', 'canceled', 'rejected', 'interrupted']);
const OK_STATUSES = new Set(['delivered', 'done', 'succeeded', 'completed', 'accepted']);

function readPayloadString(payload: Record<string, unknown> | undefined, keys: readonly string[]): string {
  if (!payload) return '';
  for (const key of keys) {
    const value = payload[key];
    if (typeof value === 'string' && value.trim().length > 0) return value.trim();
  }
  return '';
}

function humanizeStatusToken(raw: string, isZh: boolean): string {
  const key = raw.trim().toLowerCase();
  const known = STATUS_LABELS[key];
  return known ? known[isZh ? 0 : 1] : raw.trim();
}

function truncateSingleLine(raw: string, maxChars: number): string {
  const normalized = raw.replace(/\s+/g, ' ').trim();
  if (!normalized) return '';
  const chars = [...normalized];
  if (chars.length <= maxChars) return normalized;
  return `${chars.slice(0, Math.max(1, maxChars - 1)).join('').trimEnd()}…`;
}

export function parseWorkerEvents(value: unknown): WorkerEvent[] {
  if (!Array.isArray(value)) return [];
  const parsed: WorkerEvent[] = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    if (record.kind === 'tool') {
      const name = typeof record.name === 'string' ? record.name.trim() : '';
      if (!name) continue;
      const rawState = typeof record.state === 'string' ? record.state.trim().toLowerCase() : 'running';
      const state: 'running' | 'completed' | 'failed' =
        rawState === 'completed' || rawState === 'succeeded' || rawState === 'done'
          ? 'completed'
          : rawState === 'failed' || rawState === 'error' || rawState === 'denied'
            ? 'failed'
            : 'running';
      const stepId = typeof record.stepId === 'string' ? record.stepId.trim() : '';
      parsed.push({ kind: 'tool', stepId, name, state });
      continue;
    }
    if (record.kind === 'text') {
      const preview = typeof record.preview === 'string' ? record.preview.replace(/\s+/g, ' ').trim() : '';
      if (!preview) continue;
      parsed.push({ kind: 'text', preview });
      continue;
    }
    if (record.kind === 'approval') {
      const approvalId = typeof record.approvalId === 'string' ? record.approvalId.trim() : '';
      parsed.push({ kind: 'approval', approvalId });
    }
  }
  return parsed;
}

export function formatWorkerEvent(event: WorkerEvent, isZh: boolean, maxPreviewChars = 96): string {
  if (event.kind === 'approval') {
    return isZh ? '等待审批' : 'Awaiting approval';
  }
  if (event.kind === 'tool') {
    const name = event.name.trim();
    if (event.state === 'completed') {
      return isZh ? `工具 ${name} 已完成` : `Tool ${name} completed`;
    }
    if (event.state === 'failed') {
      return isZh ? `工具 ${name} 执行失败` : `Tool ${name} failed`;
    }
    return isZh ? `正在调用工具 ${name}` : `Running tool ${name}`;
  }
  return truncateSingleLine(event.preview, maxPreviewChars);
}

function pickLatestWorkerEvents(events: readonly WorkerEvent[]) {
  let approval: Extract<WorkerEvent, { kind: 'approval' }> | undefined;
  let runningTool: Extract<WorkerEvent, { kind: 'tool' }> | undefined;
  let lastTool: Extract<WorkerEvent, { kind: 'tool' }> | undefined;
  let text: Extract<WorkerEvent, { kind: 'text' }> | undefined;
  for (const event of events) {
    if (event.kind === 'approval') approval = event;
    else if (event.kind === 'tool') {
      lastTool = event;
      if (event.state === 'running') runningTool = event;
    } else if (event.kind === 'text') {
      text = event;
    }
  }
  return { approval, tool: runningTool ?? lastTool, text };
}

export function workerEventsSummary(value: unknown, isZh: boolean): string {
  const events = parseWorkerEvents(value);
  if (events.length === 0) return '';
  const { approval, tool, text } = pickLatestWorkerEvents(events);
  if (approval) {
    const approvalLabel = formatWorkerEvent(approval, isZh);
    return tool ? `${approvalLabel} · ${formatWorkerEvent(tool, isZh)}` : approvalLabel;
  }
  if (tool && text) {
    return `${formatWorkerEvent(tool, isZh)} · ${formatWorkerEvent(text, isZh, 64)}`;
  }
  if (tool) return formatWorkerEvent(tool, isZh);
  if (text) return formatWorkerEvent(text, isZh, 96);
  return '';
}

export type LiveRunProgress = {
  readonly run: MatterRun;
  readonly runtimeLabel: string;
  readonly summary: string;
  readonly approval?: { readonly approvalId: string; readonly label: string };
  readonly tool?: { readonly name: string; readonly state: 'running' | 'completed' | 'failed'; readonly label: string };
  readonly preview?: string;
};

export function formatMatterRunRuntime(run: Pick<MatterRun, 'engine' | 'model' | 'effort' | 'runtimeIdentity'>): string {
  const engine = (run.runtimeIdentity?.manifestId || run.engine || run.runtimeIdentity?.runtimeInstanceId || '').trim();
  const model = (run.runtimeIdentity?.model || run.model || '').trim();
  const effort = (run.runtimeIdentity?.effort || run.effort || '').trim();
  const parts: string[] = [];
  for (const value of [engine, model, effort]) {
    if (value && !parts.includes(value)) parts.push(value);
  }
  return parts.join(' · ');
}

export function buildLiveRunProgress(runs: readonly MatterRun[], isZh: boolean): LiveRunProgress | null {
  const running = runs.filter(run => run.state === 'running');
  if (running.length === 0) return null;
  const selected = running.find(run => parseWorkerEvents(run.workerEvents).length > 0)
    ?? running.find(run => Boolean(
      formatMatterRunRuntime(run)
      || run.hostStatus === 'running'
      || run.hostStatus === 'verifying',
    ));
  if (!selected) return null;
  const events = parseWorkerEvents(selected.workerEvents);
  const { approval, tool, text } = pickLatestWorkerEvents(events);
  const runtimeLabel = formatMatterRunRuntime(selected);
  const eventSummary = workerEventsSummary(events, isZh);
  const summary = eventSummary || (
    selected.hostStatus === 'verifying'
      ? (isZh ? '正在核验改动与结果' : 'Verifying changes and results')
      : (isZh ? '正在推进执行' : 'Execution in progress')
  );
  return {
    run: selected,
    runtimeLabel,
    summary,
    ...(approval ? { approval: { approvalId: approval.approvalId, label: formatWorkerEvent(approval, isZh) } } : {}),
    ...(tool ? { tool: { name: tool.name, state: tool.state, label: formatWorkerEvent(tool, isZh) } } : {}),
    ...(text ? { preview: truncateSingleLine(text.preview, 120) } : {}),
  };
}

function isHistoricalCleanup(payload: Record<string, unknown>): boolean {
  const previous = readPayloadString(payload, ['previousHostStatus', 'oldHostStatus', 'from', 'prev']);
  const next = readPayloadString(payload, ['hostStatus', 'nextHostStatus', 'to', 'next']);
  return previous === next && ['cancelled', 'failed', 'completed', 'delivered'].includes(next);
}

export function statusChangeSummary(payload: Record<string, unknown> | undefined, isZh: boolean): string {
  if (!payload) return '';
  if (isHistoricalCleanup(payload)) return createI18n(isZh ? 'zh-CN' : 'en-US').t('projectAgent.timeline.cleaned');
  const prevHost = readPayloadString(payload, ['previousHostStatus', 'oldHostStatus']);
  const nextHost = readPayloadString(payload, ['hostStatus', 'nextHostStatus']);
  const explicitFrom = readPayloadString(payload, ['from', 'fromStatus']);
  const explicitTo = readPayloadString(payload, ['to', 'toStatus']);
  const hostTransition = Boolean(prevHost && nextHost && prevHost.toLowerCase() !== nextHost.toLowerCase());
  const from = explicitFrom || (hostTransition ? prevHost : readPayloadString(payload, ['previousStatus', 'previousState', 'oldStatus']));
  const to = explicitTo || (hostTransition ? nextHost : readPayloadString(payload, ['status', 'nextStatus', 'state', 'lifecycleState', 'newStatus']));
  const reason = readPayloadString(payload, ['reason', 'summary', 'message', 'detail', 'failureSummary', 'blockReason']);
  if (from && to && from.toLowerCase() !== to.toLowerCase()) {
    const fromLabel = humanizeStatusToken(from, isZh);
    const toLabel = humanizeStatusToken(to, isZh);
    if (fromLabel !== toLabel) {
      const transition = `${fromLabel} → ${toLabel}`;
      return reason ? `${transition} · ${reason}` : transition;
    }
  }
  const progress = workerEventsSummary(payload.workerEvents, isZh);
  if (progress) {
    return reason ? `${progress} · ${reason}` : progress;
  }
  const singleTarget = nextHost || to;
  if (singleTarget) {
    const target = humanizeStatusToken(singleTarget, isZh);
    return reason ? `${target} · ${reason}` : target;
  }
  return reason;
}

export function foldedStatusUpdatesLabel(foldedCount: number, isZh: boolean): string {
  if (foldedCount <= 0) return '';
  if (isZh) return `已合并 ${foldedCount} 条重复状态同步`;
  return foldedCount === 1
    ? '1 repeated status update folded'
    : `${foldedCount} repeated status updates folded`;
}

export type TimelineMessageHint = {
  readonly content?: string;
  readonly turnId?: string;
};

export type FoldedTimelineEntry = {
  readonly id: string;
  readonly source: 'event' | 'activity';
  readonly seq: number;
  readonly kind: string;
  readonly title: string;
  readonly actor: string;
  readonly body: string;
  readonly createdAt: string;
  readonly tone: 'default' | 'highlight' | 'ok';
  readonly foldedCount: number;
  readonly artifactPath?: string | null;
  readonly mustFix: readonly string[];
  readonly evidenceRefs: readonly string[];
  readonly activity?: MatterActivity;
  readonly event?: MatterCollaborationEvent;
  readonly turnId?: string;
};

function extractEvidenceRefs(payload: Record<string, unknown> | undefined): string[] {
  const value = payload?.evidenceRefs;
  return Array.isArray(value)
    ? filterHumanTimelineEvidenceRefs(value.filter((ref): ref is string => typeof ref === 'string'))
    : [];
}

function activityKindLabel(kind: string, isZh: boolean): string {
  const known = ACTIVITY_LABELS[kind];
  return known ? known[isZh ? 0 : 1] : kind.replaceAll('_', ' ');
}

function activityActorLabel(actorKind: string, isZh: boolean, botName?: string): string {
  if ((actorKind === 'main_bot' || actorKind === 'parent_bot') && botName) return botName;
  const known = ACTOR_LABELS[actorKind];
  return known ? known[isZh ? 0 : 1] : actorKind.replaceAll('_', ' ');
}

function deriveTone(kind: string, payload: Record<string, unknown> | undefined): 'default' | 'highlight' | 'ok' {
  if (kind === 'run_dispatch_rejected' || kind === 'cancelled' || kind === 'matter_cancelled'
    || kind === 'matter_force_closed' || kind === 'needs_you') {
    return 'highlight';
  }
  if (kind === 'delivered' || kind === 'matter_delivered' || kind === 'matter_reviewed'
    || kind === 'resolution' || kind === 'submission') {
    return 'ok';
  }
  const target = readPayloadString(payload, ['to', 'toStatus', 'status', 'nextStatus', 'hostStatus', 'state', 'lifecycleState', 'outcome']).toLowerCase();
  if (target && HIGHLIGHT_STATUSES.has(target)) return 'highlight';
  if (target && OK_STATUSES.has(target)) return 'ok';
  return 'default';
}

function parseTimeMs(value: string | undefined): number {
  if (!value) return Number.NEGATIVE_INFINITY;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : Number.NEGATIVE_INFINITY;
}

function isBlankStatusSync(entry: FoldedTimelineEntry): boolean {
  return entry.kind === 'status_changed'
    && entry.body.length === 0
    && entry.evidenceRefs.length === 0
    && !entry.artifactPath
    && entry.mustFix.length === 0;
}

function isFoldableStatusSync(entry: FoldedTimelineEntry): boolean {
  if (isBlankStatusSync(entry)) return true;
  return entry.kind === 'status_changed'
    && entry.evidenceRefs.length === 0
    && !entry.artifactPath
    && entry.mustFix.length === 0
    && !entry.body.includes('→');
}

function mergeUniqueRefs(left: readonly string[], right: readonly string[]): string[] {
  if (right.length === 0) return [...left];
  const merged = [...left];
  for (const ref of right) {
    if (!merged.includes(ref)) merged.push(ref);
  }
  return merged;
}

/**
 * Merges Matter ledger activities and collaboration bus events into one unified newest-first timeline,
 * enriches status_changed payloads into human-readable transitions, and folds consecutive blank status_changed spam.
 */
export function foldMatterTimelineMilestones(input: {
  readonly activeRunId?: string;
  readonly activities: readonly MatterActivity[];
  readonly events: readonly MatterCollaborationEvent[];
  readonly isZh: boolean;
  readonly botName?: string;
  readonly messages?: ReadonlyMap<string, TimelineMessageHint>;
}): FoldedTimelineEntry[] {
  const { activities, events, isZh, botName, messages } = input;
  const history = createI18n(isZh ? 'zh-CN' : 'en-US').t('projectAgent.timeline.history');
  const eventEntries: FoldedTimelineEntry[] = events.map(event => ({
    id: `event:${event.eventId || event.seq}`,
    source: 'event',
    seq: event.seq,
    kind: event.kind,
    title: eventKindLabel(event.kind, isZh),
    actor: event.authorRole === 'parent_bot' && botName ? botName : eventRoleLabel(event.authorRole, isZh),
    body: event.body?.trim() || '',
    createdAt: event.createdAt,
    tone: deriveTone(event.kind, event.payload),
    foldedCount: 0,
    artifactPath: event.artifactPath ?? null,
    mustFix: mustFixItems(event),
    evidenceRefs: extractEvidenceRefs(event.payload),
    event,
  }));

  const eventById = new Map<string, number>();
  eventEntries.forEach((entry, index) => {
    if (entry.event?.eventId) eventById.set(entry.event.eventId, index);
  });

  const activityEntries: FoldedTimelineEntry[] = [];
  for (const activity of activities) {
    const milestone = MATTER_MILESTONE_ACTIVITY_KINDS.has(activity.kind)
      || (activity.kind === 'run_dispatched' && activity.payload?.state === 'rejected');
    if (!milestone) continue;
    const payload = activity.payload ?? {};
    const message = typeof payload.messageId === 'string' && !payload.sourceUnavailable
      ? messages?.get(payload.messageId)
      : undefined;
    const turnId = message?.turnId ?? (typeof payload.turnId === 'string' ? payload.turnId : undefined);
    const kind = activity.kind === 'run_dispatched' ? 'run_dispatch_rejected' : activity.kind;
    const rawBody = (activity.body || message?.content || '').trim();
    const cleanup = kind === 'status_changed' && isHistoricalCleanup(payload);
    const body = kind === 'status_changed' && (cleanup || !rawBody) ? statusChangeSummary(payload, isZh) : rawBody;
    const evidenceRefs = extractEvidenceRefs(payload);
    const coordinate = payload.exchangeKind === 'delivery'
      ? (isZh ? '决定已投递' : 'Decision delivered')
      : payload.exchangeKind === 'parent_answer'
        ? (isZh ? '主持机器人已答复' : 'Host Bot answered')
        : undefined;
    const title = coordinate || activityKindLabel(kind, isZh);
    const actor = coordinate ? '' : activityActorLabel(activity.actorKind, isZh, botName);

    const payloadEventId = typeof payload.eventId === 'string' ? payload.eventId : '';
    const matchedById = eventById.get(activity.activityId) ?? (payloadEventId ? eventById.get(payloadEventId) : undefined);
    if (matchedById !== undefined) {
      const existing = eventEntries[matchedById]!;
      eventEntries[matchedById] = {
        ...existing,
        body: existing.body || body,
        evidenceRefs: mergeUniqueRefs(existing.evidenceRefs, evidenceRefs),
        activity,
        turnId: existing.turnId ?? turnId,
      };
      continue;
    }

    const activityTime = parseTimeMs(activity.createdAt);
    const matchedByBody = body.length > 0 && !PROTECTED_ACTIVITY_KINDS.has(kind) && evidenceRefs.length === 0
      ? eventEntries.findIndex(entry => entry.body === body
        && Math.abs(parseTimeMs(entry.createdAt) - activityTime) <= 2_000)
      : -1;
    if (matchedByBody !== -1) {
      const existing = eventEntries[matchedByBody]!;
      eventEntries[matchedByBody] = {
        ...existing,
        evidenceRefs: mergeUniqueRefs(existing.evidenceRefs, evidenceRefs),
        activity: existing.activity ?? activity,
        turnId: existing.turnId ?? turnId,
      };
      continue;
    }

    activityEntries.push({
      id: `activity:${activity.activityId || activity.seq}`,
      source: 'activity',
      seq: activity.seq,
      kind,
      title,
      actor,
      body,
      createdAt: activity.createdAt,
      tone: cleanup ? 'default' : deriveTone(kind, payload),
      foldedCount: 0,
      mustFix: [],
      evidenceRefs,
      activity,
      turnId,
    });
  }

  const combined = [...eventEntries, ...activityEntries].sort((left, right) => {
    const timeDiff = parseTimeMs(right.createdAt) - parseTimeMs(left.createdAt);
    if (timeDiff !== 0) return timeDiff;
    if (left.source === right.source) return right.seq - left.seq;
    if (right.seq !== left.seq) return right.seq - left.seq;
    return left.source === 'event' ? -1 : 1;
  });

  const folded: FoldedTimelineEntry[] = [];
  for (let entry of combined) {
    const runId = entry.event?.runId || readPayloadString(entry.activity?.payload, ['runId', 'sessionId'])
      || readPayloadString(entry.event?.payload, ['runId', 'sessionId']);
    if (input.activeRunId && runId && runId !== input.activeRunId) {
      entry = { ...entry, title: `${history} · ${entry.title}` };
    }
    const previous = folded.at(-1);
    if (
      previous
      && isFoldableStatusSync(entry)
      && isFoldableStatusSync(previous)
      && previous.title === entry.title
      && previous.actor === entry.actor
      && previous.body === entry.body
    ) {
      folded[folded.length - 1] = { ...previous, foldedCount: previous.foldedCount + 1 };
      continue;
    }
    folded.push(entry);
  }
  return folded;
}

export function matterWaitReason(reason: string, zh: boolean): string {
  switch (reason.trim()) {
    case 'Waiting for the linked Worker to resume':
      return zh ? '等待关联的协作助手恢复执行' : reason;
    case 'autonomous_chain_limit':
      return zh ? '已暂停自动派发，等待你拍板确认' : 'Automatic dispatch paused; waiting for your decision';
    case 'autonomous_retry_limit':
    case 'autonomous_retry_limit_reached':
      return zh ? '自动重试已达上限，等待你拍板确认' : 'Automatic retry limit reached; waiting for your decision';
    default:
      return reason;
  }
}
