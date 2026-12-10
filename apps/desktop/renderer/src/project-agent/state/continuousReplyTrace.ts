import type { ConversationDisplayRow } from './botConversationState';
import { replyTrace, type ReplyTrace, type TraceStep } from './replyTraceState.ts';

export const CONTINUOUS_TRACE_LIMIT = 12;

export type ReplySegmentReason = 'yielded' | 'retry' | 'continued';

type TraceRow = Exclude<ConversationDisplayRow, { type: 'separator' }>;

export interface LoadedReplySegment {
  readonly id: string;
  readonly row: TraceRow;
}

export interface ReplyTraceMark {
  /** 1-based part number of the incoming segment. */
  readonly segment: number;
  /** Why the previous segment ended. */
  readonly reason: ReplySegmentReason;
  readonly beforeStepId: string;
  readonly steps: number;
  readonly durationMs?: number;
}

export interface StitchedReplyTrace {
  readonly trace: ReplyTrace;
  readonly marks: readonly ReplyTraceMark[];
}

export function previousReplyTurnId(row: ConversationDisplayRow | undefined): string | undefined {
  if (!row || row.type === 'separator') return undefined;
  if (row.type === 'activity') return row.activity.priorWorkTrace?.previousTurnId;
  return (row.processTurn ?? row.message).meta.workTrace?.previousTurnId;
}

export function replySegmentReason(row: TraceRow): ReplySegmentReason {
  const message = row.type === 'message' ? row.message : undefined;
  const outcome = row.type === 'message' ? (row.processTurn ?? message)?.meta.diagnosticTiming?.outcome : undefined;
  if (outcome === 'yielded') return 'yielded';
  if (outcome === 'stopped' || outcome === 'error') return 'retry';
  const phase = row.activity?.phase;
  if (phase === 'stopped' || phase === 'error') return 'retry';
  if (message?.cards.some(card => card.kind === 'agent_stopped' || card.kind === 'agent_unavailable')) return 'retry';
  return 'continued';
}

function segmentStarted(row: TraceRow): number {
  const raw = row.type === 'activity'
    ? row.activity.startedAt
    : row.processTurn?.meta.diagnosticTiming?.startedAt ?? row.message.meta.diagnosticTiming?.startedAt ?? row.message.createdAt;
  const parsed = Date.parse(raw ?? '');
  return Number.isFinite(parsed) ? parsed : 0;
}

function shiftStep(step: TraceStep, index: number, shift: number): TraceStep {
  return {
    ...step,
    id: `${index}:${step.id}`,
    segment: index,
    ...(step.started === undefined ? {} : { started: step.started + shift }),
    ...(step.ended === undefined ? {} : { ended: step.ended + shift }),
  };
}

/** One segment stays identical to replyTrace. Several segments share part 1's start as 0s. */
export function stitchReplyTraces(rows: readonly TraceRow[], now: number, workspacePath?: string): StitchedReplyTrace {
  if (rows.length === 0) return { trace: { steps: [], failures: 0, toolCount: 0 }, marks: [] };
  if (rows.length === 1) return { trace: replyTrace(rows[0], now, workspacePath), marks: [] };
  const parts = rows.map(row => ({ row, trace: replyTrace(row, now, workspacePath), reason: replySegmentReason(row) }));
  const origin = parts.map(part => part.trace.started).find((value): value is number => value !== undefined);
  let cursor = origin;
  const steps: TraceStep[] = [];
  const marks: ReplyTraceMark[] = [];
  let failures = 0;
  let toolCount = 0;
  let toolTime = 0;
  let modelTime = 0;
  let hasToolTime = false;
  let hasModelTime = false;
  parts.forEach((part, index) => {
    const localStart = part.trace.started;
    const shift = localStart !== undefined && cursor !== undefined && index > 0 && localStart < cursor ? cursor - localStart : 0;
    const shifted = part.trace.steps.map(step => shiftStep(step, index, shift));
    if (index > 0) marks.push({
      segment: index + 1,
      reason: parts[index - 1].reason,
      beforeStepId: shifted[0]?.id ?? `part:${index}`,
      steps: part.trace.toolCount,
      ...(part.trace.total !== undefined ? { durationMs: part.trace.total } : {}),
    });
    steps.push(...shifted);
    failures += part.trace.failures;
    toolCount += part.trace.toolCount;
    if (part.trace.toolTime !== undefined) { hasToolTime = true; toolTime += part.trace.toolTime; }
    if (part.trace.modelTime !== undefined) { hasModelTime = true; modelTime += part.trace.modelTime; }
    const shiftedEnd = shifted.reduce((max, step) => Math.max(max, step.ended ?? step.started ?? cursor ?? 0), cursor ?? 0);
    const partEnd = localStart !== undefined && part.trace.total !== undefined ? localStart + shift + part.trace.total : shiftedEnd;
    cursor = Math.max(shiftedEnd, partEnd, cursor ?? 0);
  });
  const phase = [...parts].reverse().find(part => part.trace.phase)?.trace.phase;
  const contextUsage = [...parts].reverse().find(part => part.trace.contextUsage)?.trace.contextUsage;
  const summed = parts.reduce((sum, part) => sum + (part.trace.total ?? 0), 0);
  const spanned = origin !== undefined && cursor !== undefined ? Math.max(cursor - origin, 0) : summed;
  return {
    trace: {
      steps, started: origin, total: Math.max(spanned, summed), phase, failures, toolCount,
      ...(hasToolTime ? { toolTime } : {}),
      ...(hasModelTime ? { modelTime } : {}),
      ...(parts.some(part => part.trace.hasEngineEventTiming) ? { hasEngineEventTiming: true } : {}),
      ...(contextUsage ? { contextUsage } : {}),
    },
    marks,
  };
}

export function orderReplySegments(segments: readonly LoadedReplySegment[]): LoadedReplySegment[] {
  return [...segments].sort((left, right) => segmentStarted(left.row) - segmentStarted(right.row) || left.id.localeCompare(right.id));
}

/** Walk previousTurnId plus known sibling ids. The cap stops the walk; the oldest unloaded predecessor stays available. */
export async function loadReplySegmentChain(input: {
  readonly currentId: string;
  readonly current?: TraceRow;
  readonly seedIds?: readonly string[];
  readonly limit: number;
  readonly read: (id: string) => Promise<TraceRow | undefined>;
}): Promise<{ segments: LoadedReplySegment[]; earlierTurnId?: string }> {
  const seen = new Set<string>();
  const pending: string[] = [];
  const enqueue = (id?: string) => {
    if (!id || seen.has(id)) return;
    seen.add(id);
    pending.push(id);
  };
  enqueue(input.currentId);
  for (const id of input.seedIds ?? []) enqueue(id);
  const loaded: LoadedReplySegment[] = [];
  let earlierTurnId: string | undefined;
  while (pending.length) {
    if (loaded.length >= input.limit) {
      earlierTurnId = pending[0];
      break;
    }
    const id = pending.shift()!;
    const known = id === input.currentId ? input.current : undefined;
    const row = known ?? await input.read(id);
    if (!row) continue;
    loaded.push({ id, row });
    enqueue(previousReplyTurnId(row));
  }
  const segments = orderReplySegments(loaded);
  const oldestPrevious = segments[0] ? previousReplyTurnId(segments[0].row) : undefined;
  if (oldestPrevious && !segments.some(segment => segment.id === oldestPrevious)) earlierTurnId = oldestPrevious;
  return { segments, ...(earlierTurnId ? { earlierTurnId } : {}) };
}
