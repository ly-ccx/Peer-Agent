import type { ReplyTraceModelSpan, ReplyTraceSummary, ReplyTraceTool, WorkReplyTrace } from '@peer-agent/protocol';

function record(value: unknown): Readonly<Record<string, unknown>> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

export function traceNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 8.64e15 ? value : undefined;
}

export function traceClock(value: string | undefined): number | undefined {
  return value ? traceNumber(Date.parse(value)) : undefined;
}

export function readTraceTool(value: unknown): ReplyTraceTool | undefined {
  const { verb, status, commandPreview, targetSummary, errorCode, errorSummary, matchCount } = record(value);
  const text = (v: unknown) => typeof v === 'string' && v.trim() ? v.slice(0, 160) : undefined;
  const name = text(verb);
  return name ? {
    verb: name, status: (['done', 'failed', 'cancelled', 'unknown'] as const).find(value => status === value), commandPreview: text(commandPreview), targetSummary: text(targetSummary),
    errorCode: text(errorCode), errorSummary: text(errorSummary), matchCount: traceNumber(matchCount),
  } : undefined;
}

export function readTraceSummary(value: unknown): ReplyTraceSummary | undefined {
  const { steps, failures, totalDurationMs, modelDurationMs, toolDurationMs } = record(value);
  const count = traceNumber(steps), errors = traceNumber(failures);
  if (!Number.isInteger(count) || !Number.isInteger(errors) || count === undefined || errors === undefined || errors > count) return undefined;
  return { steps: count, failures: errors, totalDurationMs: traceNumber(totalDurationMs),
    modelDurationMs: traceNumber(modelDurationMs), toolDurationMs: traceNumber(toolDurationMs) };
}

export function readWorkReplyTrace(value: unknown): WorkReplyTrace | undefined {
  const { startedAt, summary, previousTurnId } = record(value);
  const totals = readTraceSummary(summary);
  if (!totals || typeof startedAt !== 'string' || traceClock(startedAt) === undefined) return undefined;
  return {
    startedAt, summary: totals,
    ...(typeof previousTurnId === 'string' && previousTurnId.length <= 200 && previousTurnId ? { previousTurnId } : {}),
  };
}

export function readTraceModelSpans(value: unknown, allowOpen = false): ReplyTraceModelSpan[] | undefined {
  if (!Array.isArray(value)) return undefined;
  let remaining = 8_000;
  return value.slice(0, 100).flatMap<ReplyTraceModelSpan>(item => {
    const { id, timingSource, inProgress, startedAtMs, endedAtMs, durationMs, text, failed } = record(item);
    const start = traceNumber(startedAtMs), end = traceNumber(endedAtMs), duration = traceNumber(durationMs);
    const source = timingSource === 'engine_events' || timingSource === 'measured' ? timingSource : undefined;
    const spanId = traceNumber(id);
    if (start === undefined) return [];
    if (allowOpen && source === 'engine_events' && inProgress === true && endedAtMs == null && Number.isSafeInteger(spanId)) {
      return [{ id: spanId, timingSource: source, startedAtMs: start, inProgress: true, durationMs: 0 }];
    }
    if (end === undefined || end < start || duration === undefined) return [];
    const visible = typeof text === 'string' && failed !== true ? text.slice(0, remaining).trim() : '';
    remaining -= visible.length;
    return [{ startedAtMs: start, endedAtMs: end, durationMs: duration, failed: failed === true,
      ...(Number.isSafeInteger(spanId) ? { id: spanId } : {}),
      ...(source ? { timingSource: source } : {}),
      ...(visible ? { text: visible } : {}) }];
  });
}
