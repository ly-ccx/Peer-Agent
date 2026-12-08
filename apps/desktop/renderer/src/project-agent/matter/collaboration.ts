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
