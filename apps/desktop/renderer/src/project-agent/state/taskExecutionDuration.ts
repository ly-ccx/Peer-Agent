import type { I18nRuntime } from '@peer-agent/i18n';
import { processDuration, processSeconds } from './processDuration.ts';

export interface TaskExecutionTiming {
  readonly status: string;
  readonly spawnedAt?: string;
  readonly startedAt?: string;
  readonly endedAt?: string;
}

export function isExecutionTicking(timing: TaskExecutionTiming): boolean {
  return timing.status === 'running' && !timing.endedAt && Number.isFinite(Date.parse(timing.startedAt ?? ''));
}

const pad = (n: number) => String(n).padStart(2, '0');

export function formatCompactElapsed(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '';
  const totalSeconds = Math.floor(ms / 1000);
  if (totalSeconds < 60) return `${totalSeconds}s`;
  if (totalSeconds < 3600) {
    return `${Math.floor(totalSeconds / 60)}m${pad(totalSeconds % 60)}s`;
  }
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  return `${hours}h${pad(minutes)}m`;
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
  timing: Pick<TaskExecutionTiming, 'status' | 'spawnedAt' | 'startedAt' | 'endedAt'> | undefined,
  tone: string,
): InlineWorkerElapsedSpec {
  if (!timing || timing.status === 'queued' || tone === 'queued') return null;
  const startedMs = parseTimestampMs(timing.startedAt);
  const endedMs = parseTimestampMs(timing.endedAt);
  if (startedMs !== null && endedMs !== null && endedMs >= startedMs) {
    return { kind: 'settled', elapsedMs: endedMs - startedMs };
  }
  if (tone === 'active' && endedMs === null) {
    const liveStart = startedMs ?? parseTimestampMs(timing.spawnedAt);
    if (liveStart !== null) return { kind: 'live', startedMs: liveStart };
  }
  return null;
}

export function formatInlineWorkerElapsed(spec: InlineWorkerElapsedSpec, now: number): string {
  if (!spec) return '';
  if (spec.kind === 'settled') {
    if (!Number.isFinite(spec.elapsedMs) || spec.elapsedMs < 0) return '';
    return spec.elapsedMs < 1000 ? '<1s' : formatCompactElapsed(spec.elapsedMs);
  }
  return formatCompactElapsed(Math.max(0, now - spec.startedMs));
}

export function inlineElapsedNextDelay(elapsedMs: number): number {
  const safe = Number.isFinite(elapsedMs) && elapsedMs > 0 ? elapsedMs : 0;
  const interval = safe < 3_600_000 ? 1_000 : 60_000;
  return interval - (safe % interval);
}

export function stopwatchDuration(seconds: number): string {
  const whole = Math.floor(seconds);
  const hours = Math.floor(whole / 3600);
  return `${hours ? `${hours}:` : ''}${pad(Math.floor(whole / 60) % 60)}:${pad(whole % 60)}`;
}

export function coarseDuration(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  if (!minutes) return '<1m';
  return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${pad(minutes % 60)}m`;
}

export function taskExecutionLabel(timing: TaskExecutionTiming, surface: 'header' | 'sidebar', now: number, i18n: I18nRuntime): string | null {
  if (timing.status === 'queued' || timing.status === 'starting') return null;
  const ticking = isExecutionTicking(timing);
  const seconds = processSeconds(timing.startedAt, timing.endedAt, now, !ticking);
  if (seconds === null) return null;
  if (surface === 'sidebar') return coarseDuration(seconds);
  return ticking ? stopwatchDuration(seconds) : processDuration(seconds, i18n);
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
