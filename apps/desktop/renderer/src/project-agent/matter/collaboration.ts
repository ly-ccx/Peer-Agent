import type {
  MatterArtifactRead,
  MatterCollaborationEvent,
  MatterResult,
  MatterRevisionReceipt,
} from '@peer-agent/protocol';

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

export function openTimelineArtifact(path: string): {
  readonly tab: 'report' | 'diff';
  readonly source?: 'report' | 'spec';
  readonly reportPath?: string;
  readonly diffPath?: string;
} {
  if (path.endsWith('diff.json')) return { tab: 'diff', diffPath: path };
  if (path.endsWith('spec.md')) return { tab: 'report', source: 'spec' };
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

export function matterCancelConfirmCopy(number: number, live: boolean, isZh: boolean): string {
  if (!isZh) {
    return live
      ? `Cancel matter #${number}? It moves to history and stops work in progress.`
      : `Cancel matter #${number}? It moves to history.`;
  }
  return live
    ? `确认取消任务书 #${number}？取消后将移入历史归档，并中止进行中的子任务`
    : `确认取消任务书 #${number}？取消后将移入历史归档`;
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
