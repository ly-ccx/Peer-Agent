import type { I18nRuntime } from '@peer-agent/i18n';
import { processDuration, processSeconds } from './processDuration.ts';

export interface TaskExecutionTiming {
  readonly status: string;
  readonly spawnedAt?: string;
  readonly startedAt?: string;
  readonly endedAt?: string;
  readonly durationMs?: number | null;
}

export function isExecutionTicking(timing: TaskExecutionTiming): boolean {
  return timing.status === 'running' && !timing.endedAt && Number.isFinite(Date.parse(timing.startedAt ?? ''));
}

const pad = (n: number) => String(n).padStart(2, '0');

/**
 * Single product-wide execution duration formatter (ADR 164 §5.3).
 * Returns `null` when duration is absent, non-finite, or `<= 0` (never fabricates `0 ms` / `0s`).
 */
export function formatDuration(ms: number | null | undefined, _locale?: string): string | null {
  if (ms == null || !Number.isFinite(ms) || ms <= 0) return null;
  if (ms < 1000) return '<1s';
  const totalSeconds = Math.floor(ms / 1000);
  if (totalSeconds < 60) return `${totalSeconds}s`;
  if (totalSeconds < 3600) {
    return `${Math.floor(totalSeconds / 60)}m ${pad(totalSeconds % 60)}s`;
  }
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  return `${hours}h ${pad(minutes)}m`;
}

export function formatCompactElapsed(ms: number): string {
  return formatDuration(ms) ?? '';
}

export type InlineWorkerElapsedSpec =
  | { readonly kind: 'live'; readonly startedMs: number }
  | { readonly kind: 'settled'; readonly elapsedMs: number }
  | null;

function parseTimestampMs(value?: string): number | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function resolveInlineWorkerElapsed(
  timing: Pick<TaskExecutionTiming, 'status' | 'spawnedAt' | 'startedAt' | 'endedAt' | 'durationMs'> | undefined,
  tone: string,
  presentationDurationMs?: number | null,
): InlineWorkerElapsedSpec {
  if (timing?.status === 'queued' || tone === 'queued') return null;
  const startedMs = parseTimestampMs(timing?.startedAt);
  const endedMs = parseTimestampMs(timing?.endedAt);
  if (tone === 'active' && endedMs === null) {
    const liveStart = startedMs ?? parseTimestampMs(timing?.spawnedAt);
    if (liveStart !== null) return { kind: 'live', startedMs: liveStart };
  }
  const authoritativeMs = presentationDurationMs ?? timing?.durationMs;
  if (typeof authoritativeMs === 'number' && Number.isFinite(authoritativeMs) && authoritativeMs > 0) {
    return { kind: 'settled', elapsedMs: authoritativeMs };
  }
  if (startedMs !== null && endedMs !== null && endedMs > startedMs) {
    return { kind: 'settled', elapsedMs: endedMs - startedMs };
  }
  return null;
}

export function formatInlineWorkerElapsed(spec: InlineWorkerElapsedSpec, now: number, locale?: string): string {
  if (!spec) return '';
  if (spec.kind === 'settled') {
    return formatDuration(spec.elapsedMs, locale) ?? '';
  }
  const elapsed = now - spec.startedMs;
  if (!Number.isFinite(elapsed) || elapsed < 0) return '';
  return formatDuration(Math.max(1, elapsed), locale) ?? '';
}

export function inlineElapsedNextDelay(elapsedMs: number): number {
  const safe = Number.isFinite(elapsedMs) && elapsedMs > 0 ? elapsedMs : 0;
  const interval = safe < 3_600_000 ? 1_000 : 60_000;
  return interval - (safe % interval);
}

export function taskExecutionLabel(
  timing: TaskExecutionTiming,
  _surface: 'header' | 'sidebar',
  now: number,
  i18n: I18nRuntime,
): string | null {
  if (timing.status === 'queued' || timing.status === 'starting') return null;
  const ticking = isExecutionTicking(timing);
  if (!ticking && typeof timing.durationMs === 'number' && Number.isFinite(timing.durationMs) && timing.durationMs > 0) {
    return formatDuration(timing.durationMs, i18n.locale);
  }
  const seconds = processSeconds(timing.startedAt, timing.endedAt, now, !ticking);
  if (seconds === null) return null;
  const ms = Math.round(seconds * 1000);
  if (ticking) {
    return formatDuration(Math.max(1, ms), i18n.locale);
  }
  return formatDuration(ms, i18n.locale);
}

export function taskExecutionTitle(timing: TaskExecutionTiming, i18n: I18nRuntime): string | undefined {
  const lines: string[] = [];
  for (const [key, value] of [
    ['projectAgent.taskTiming.spawned', timing.spawnedAt],
    ['projectAgent.taskTiming.started', timing.startedAt],
    ['projectAgent.taskTiming.ended', timing.endedAt],
  ] as const) {
    const ms = Date.parse(value ?? '');
    if (Number.isFinite(ms)) {
      lines.push(i18n.t(key, { time: new Intl.DateTimeFormat(i18n.locale, { dateStyle: 'medium', timeStyle: 'medium' }).format(ms) }));
    }
  }
  const queued = processSeconds(timing.spawnedAt, timing.startedAt, 0, true);
  if (queued !== null && queued >= 1) lines.push(i18n.t('projectAgent.taskTiming.queuedFor', { duration: processDuration(queued, i18n) }));
  return lines.join('\n') || undefined;
}
