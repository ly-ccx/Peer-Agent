import { readAcpDenialDiagnostic, toolActivityPreview, type AcpDenialDiagnostic, type ProjectAgentActivity, type ProjectAgentToolPreview, type ReplyTraceSummary, type ReplyTraceTool } from '@peer-agent/protocol';
import { toolResultRecords, toolResultStatus, toolStepStatus } from '../drawer/agentProcess.ts';
import type { BotReplyRow } from './botReplyContinuity';
import type { BotToolRound, ConversationDisplayRow, RuntimeContextUsage } from './botConversationState';
import { readTraceModelSpans, readTraceTool, traceClock, traceNumber } from './replyTraceFacts.ts';

export type TraceFilter = 'all' | 'failure' | 'command' | 'thought';

export interface TraceFilterOption {
  readonly filter: TraceFilter;
  readonly count: number;
}

export interface TraceFilterState {
  readonly total: number;
  readonly options: readonly TraceFilterOption[];
  readonly effectiveFilter: TraceFilter;
}

const TRACE_SUB_FILTERS = ['failure', 'command', 'thought'] as const;

export interface TraceStep {
  readonly id: string;
  readonly kind: 'tool' | 'thought' | 'model';
  readonly name: string;
  readonly text: string;
  readonly started?: number;
  readonly ended?: number;
  readonly duration?: number;
  readonly failed?: boolean;
  readonly inProgress?: boolean;
  readonly timingSource?: 'measured' | 'engine_events';
  readonly status?: ReturnType<typeof toolStepStatus>;
  readonly details?: ReplyTraceTool;
  readonly denial?: AcpDenialDiagnostic;
  readonly input?: ProjectAgentToolPreview;
  readonly output?: ProjectAgentToolPreview;
  /** Present when several execution slices share one timeline. */
  readonly segment?: number;
}

export interface ReplyTrace {
  readonly steps: readonly TraceStep[];
  readonly started?: number;
  readonly total?: number;
  readonly modelTime?: number;
  readonly hasEngineEventTiming?: boolean;
  readonly toolTime?: number;
  readonly failures: number;
  readonly toolCount: number;
  readonly phase?: ProjectAgentActivity['phase'];
  readonly contextUsage?: RuntimeContextUsage;
}

export function readContextUsage(value: unknown): RuntimeContextUsage | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  const used = typeof record.used === 'number' && Number.isFinite(record.used) && record.used > 0 ? record.used : undefined;
  const size = typeof record.size === 'number' && Number.isFinite(record.size) && record.size > 0 ? record.size : undefined;
  if (used === undefined) return undefined;
  return size !== undefined ? { used, size } : { used };
}

export function formatContextTokens(count: number): string {
  if (count >= 1_000_000) {
    return `${(count / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`;
  }
  if (count >= 1_000) {
    return `${(count / 1_000).toFixed(1).replace(/\.0$/, '')}k`;
  }
  return `${Math.round(count)}`;
}

export function formatContextUsage(usage: RuntimeContextUsage): string {
  const used = formatContextTokens(usage.used);
  return usage.size && usage.size > 0 ? `${used} / ${formatContextTokens(usage.size)}` : used;
}

const VERBS: Readonly<Record<string, string>> = {
  bash: 'bash', shell: 'bash', run_command: 'bash', exec_command: 'bash',
  read_file: 'read', read_files: 'read', view_image: 'read', glob_files: 'glob',
  grep_search: 'grep', search_files: 'grep', search_text: 'grep', grep: 'grep', rg: 'grep',
  write_file: 'write', edit_file: 'edit', apply_patch: 'edit', spawn_session: 'spawn', cancel_session: 'cancel',
};
const READ_ONLY = new Set(['read', 'grep', 'glob', 'get_session', 'search_conversation', 'web_search', 'web_fetch', 'memory_search',
  'list_sessions', 'list_matters', 'list_objectives', 'list_project_bots', 'list_files', 'list_directory']);
const COMMANDS = new Set(['bash', 'spawn', 'cancel', 'create_matter', 'dispatch_matter_run', 'message_session', 'resume_session', 'reprioritize_session']);

function clean(value: string): string {
  return toolActivityPreview(value, 160).text.replace(/\bprivate_[\w-]+/gi, '[redacted]').trim();
}

function firstText(value: unknown, keys: readonly string[]): string {
  if (!value || typeof value !== 'object') return '';
  const record = value as Record<string, unknown>;
  for (const key of keys) {
    const item = record[key];
    if (typeof item === 'string' && item.trim()) return item.trim();
  }
  return '';
}

function firstLine(text: string): string {
  return text.split(/\r?\n/).find(line => line.trim())?.trim() ?? '';
}

function relativePath(path: string, workspacePath?: string): string {
  const normalized = path.replace(/\\/g, '/');
  const homeMarker = normalized.indexOf('/.peer-agent/');
  if (homeMarker >= 0) return normalized.slice(homeMarker + 1);
  const root = workspacePath?.replace(/\\/g, '/').replace(/\/$/, '');
  return root && normalized.startsWith(`${root}/`) ? normalized.slice(root.length + 1) : normalized;
}

function previewValue(preview?: ProjectAgentToolPreview): unknown {
  if (!preview?.text) return undefined;
  try { return JSON.parse(preview.text); }
  catch { return preview.text; }
}

export function traceToolDetails(name: string, input: unknown, result: unknown, failed: boolean,
  workspacePath?: string, recorded?: ReplyTraceTool): ReplyTraceTool {
  const verb = recorded?.verb || (Object.hasOwn(VERBS, name) ? VERBS[name]
    : name.startsWith('browser_') ? 'browser' : name.startsWith('mcp__') ? 'mcp' : name.includes('_matter') ? 'matter' : name);
  const args = input && typeof input === 'object' ? input as Record<string, unknown> : {};
  const shell = verb === 'bash' ? firstLine(firstText(args, ['command', 'cmd', 'script'])) : '';
  const command = shell.replace(/^cd\s+.+?\s+&&\s+/, '');
  let target = '';
  const rawPath = firstText(args, ['path', 'file', 'filePath', 'file_path', 'directory'])
    || (Array.isArray(args.paths) && typeof args.paths[0] === 'string' ? args.paths[0] : '');
  const query = firstText(args, ['query', 'pattern']);
  const title = firstText(args, ['title']);
  if (query && ['grep', 'search_conversation', 'web_search'].includes(verb)) target = JSON.stringify(query);
  else if (rawPath) {
    const start = traceNumber(args.startLine ?? args.start_line ?? args.offset ?? args.line);
    const end = traceNumber(args.endLine ?? args.end_line);
    target = relativePath(rawPath, workspacePath);
    if (start !== undefined) target += `:${start}${end !== undefined && end !== start ? `-${end}` : ''}`;
  } else if (title) target = `title=${JSON.stringify(title)}`;
  else {
    const url = firstText(args, ['url']);
    if (url) {
      try { const parsed = new URL(url); target = parsed.host + parsed.pathname; }
      catch { target = ''; }
    }
    if (!target) target = firstText(args, ['ref', 'query', 'operation', 'matterId', 'matter_id', 'sessionId', 'session_id', 'issueId', 'id', 'name']);
  }
  let errorCode = recorded?.errorCode;
  let errorSummary = recorded?.errorSummary;
  let matchCount = recorded?.matchCount;
  for (const row of toolResultRecords(result).reverse()) {
    if (!failed && verb === 'grep') {
      matchCount ??= traceNumber(row.matchCount ?? row.totalMatches ?? row.count)
        ?? (Array.isArray(row.matches) ? row.matches.length : undefined);
    }
    if (!failed) continue;
    const errorText = typeof row.error === 'string' ? row.error : '';
    const exitCode = row.exitCode ?? row.exit_code ?? row.code;
    errorCode ||= clean(firstText(row.error, ['code']) || firstText(row, ['code', 'errorCode'])
      || (/^[A-Z][A-Z_0-9]+$/.test(errorText) ? errorText : '')
      || (typeof exitCode === 'number' && exitCode !== 0 ? `exit ${exitCode}` : ''));
    errorSummary ||= clean(firstLine(firstText(row.error, ['message', 'reason', 'detail'])
      || firstText(row, ['stderr', 'message', 'reason', 'detail']) || errorText));
  }
  if (failed && typeof result === 'string' && !toolResultRecords(result).length) errorSummary ||= clean(firstLine(result));
  return {
    verb, commandPreview: recorded?.commandPreview || clean(command) || undefined,
    targetSummary: recorded?.targetSummary || clean(target) || undefined,
    errorCode: errorCode || undefined, errorSummary: errorSummary || undefined, matchCount,
  };
}

function isFailure(status: TraceStep['status']): boolean {
  return status === 'failed' || status === 'cancelled' || status === 'unknown' || status === 'stopped';
}

function traceDenial(result: unknown, trace?: ReplyTraceTool): AcpDenialDiagnostic | undefined {
  const denied = toolResultRecords(result).find(row => row.status === 'denied');
  const diagnostic = readAcpDenialDiagnostic(denied?.denial)
    ?? readAcpDenialDiagnostic({ denialReasonCode: trace?.errorCode });
  return diagnostic?.denialReasonCode ? diagnostic : undefined;
}

function deniedTraceDetails(denial: AcpDenialDiagnostic): ReplyTraceTool {
  return { verb: denial.deniedToolName ?? denial.deniedTool ?? 'external_tool',
    targetSummary: denial.deniedTargetSummary };
}

function storedSteps(rounds: readonly BotToolRound[], workspacePath?: string, outcome?: 'stopped' | 'error'): TraceStep[] {
  let remaining = 32_000;
  const preview = (value: unknown, limit: number) => {
    const result = toolActivityPreview(value, Math.min(remaining, limit));
    remaining -= result.text.length;
    return result;
  };
  const steps: TraceStep[] = [];
  for (const round of rounds) {
    for (const call of round.toolCalls) {
      if (steps.length >= 100) return steps;
      if (call.name === 'post_reply') continue;
      const denial = traceDenial(call.result, call.trace);
      const output = denial ? undefined : preview(call.result, 4_000);
      const factual = call.dispatchOutcome === 'unknown' || call.effectStatus === 'unknown' ? 'unknown'
        : call.trace?.status ?? (call.effectStatus === 'success' ? 'done'
          : call.effectStatus === 'cancelled' ? 'cancelled'
            : call.effectStatus === 'failed' || call.effectStatus === 'denied' ? 'failed' : toolResultStatus(call.result));
      const status = denial ? 'failed' : toolStepStatus(factual, output, outcome);
      const failed = isFailure(status);
      const input = denial ? undefined : preview(call.input, 2_000);
      const details = denial ? deniedTraceDetails(denial)
        : traceToolDetails(call.name, call.input, call.result, failed, workspacePath, call.trace);
      steps.push({
        id: `tool:${call.toolCallId ?? steps.length}`, kind: 'tool', name: denial ? details.verb : call.name, text: '', status, failed,
        started: call.startedAtMs, ended: call.endedAtMs,
        duration: call.durationMs ?? durationBetween(call.startedAtMs, call.endedAtMs),
        input, output, details, ...(denial ? { denial } : {}),
      });
    }
  }
  return steps;
}

function durationBetween(start?: number, end?: number): number | undefined {
  return start !== undefined && end !== undefined && end >= start ? end - start : undefined;
}

export function replyTrace(row: Exclude<ConversationDisplayRow, { type: 'separator' }>, now: number, workspacePath?: string): ReplyTrace {
  const activity = row.activity;
  const message = row.type === 'message' ? row.message : undefined;
  const turn = row.type === 'message' ? row.processTurn : undefined;
  const summary = turn?.meta.traceSummary ?? message?.meta.traceSummary;
  const timing = turn?.meta.diagnosticTiming ?? message?.meta.diagnosticTiming;
  const outcome = message?.cards.some(card => card.kind === 'agent_stopped') ? 'stopped'
    : message?.cards.some(card => card.kind === 'agent_unavailable') ? 'error' : undefined;
  const phase = activity?.phase ?? outcome;
  const rawRounds = row.type === 'message' ? row.processRounds ?? [] : [];
  const tools = storedSteps(rawRounds, workspacePath, outcome);
  const toolIds = new Set(tools.map(step => step.id));
  for (const segment of activity?.segments ?? []) {
    if (segment.kind !== 'tool' || segment.name === 'post_reply') continue;
    const id = `tool:${segment.id}`;
    if (toolIds.has(id)) continue;
    const recorded = readTraceTool(segment.trace);
    const result = previewValue(segment.result);
    const denial = traceDenial(result, recorded);
    const status = denial ? 'failed' : toolStepStatus(recorded?.status ?? segment.status, segment.result, outcome);
    const failed = isFailure(status);
    const started = traceNumber(segment.startedAtMs) ?? traceClock(segment.startedAt);
    const ended = traceNumber(segment.endedAtMs) ?? traceClock(segment.finishedAt);
    const details = denial ? deniedTraceDetails(denial)
      : traceToolDetails(segment.name, previewValue(segment.input), result, failed, workspacePath, recorded);
    tools.push({ id, kind: 'tool', name: denial ? details.verb : segment.name,
      text: denial ? '' : details.commandPreview || details.targetSummary || clean(segment.summary ?? ''),
      started, ended, duration: traceNumber(segment.durationMs) ?? durationBetween(started, ended),
      status, failed, details, ...(denial ? { denial } : { input: segment.input, output: segment.result }) });
  }
  const spans = readTraceModelSpans(
    activity?.modelSpans ?? turn?.traceModelSpans ?? message?.traceModelSpans,
    Boolean(activity && !activity.finishedAt && !['done', 'error', 'stopped', 'disposed'].includes(activity.phase)),
  ) ?? [];
  const models: TraceStep[] = spans.map((span, index) => {
    const ended = span.inProgress ? Math.max(span.startedAtMs, now) : span.endedAtMs;
    return {
      id: `model:${span.id ?? index}`, kind: span.text ? 'thought' : 'model', name: 'model', text: span.text ?? '',
      started: span.startedAtMs, ended, duration: span.inProgress ? durationBetween(span.startedAtMs, ended) : span.durationMs,
      failed: span.failed, timingSource: span.timingSource, inProgress: span.inProgress,
    };
  });
  const explicitText = activity ? activity.segments.filter(segment => segment.kind === 'text' || segment.kind === 'reasoning_summary')
    : row.type === 'message' ? row.processUpdates ?? [] : [];
  const seenText = new Set([message?.content.trim(), ...models.map(model => model.text)]);
  for (const update of explicitText) {
    const text = update.text.trim();
    if (text && !seenText.has(text)) models.push({ id: `public:${update.id}`, kind: 'thought', name: 'model', text });
  }
  const started = traceClock(activity?.startedAt) ?? traceClock(timing?.startedAt);
  const total = activity ? durationBetween(started, activity.finishedAt ? traceClock(activity.finishedAt) : now)
    : summary?.totalDurationMs ?? timing?.durationMs;
  const toolTimings = tools.filter(step => step.duration !== undefined);
  const contextUsage = readContextUsage(turn?.meta.runtimeContextUsage ?? message?.meta.runtimeContextUsage);
  return {
    steps: [...tools, ...models].sort((a, b) => (a.started ?? Infinity) - (b.started ?? Infinity)),
    started, total, phase, failures: tools.filter(step => step.failed).length, toolCount: tools.length,
    toolTime: toolTimings.length ? toolTimings.reduce((sum, step) => sum + (step.duration ?? 0), 0) : undefined,
    modelTime: spans.length ? models.reduce((sum, step) => sum + (step.duration ?? 0), 0) : undefined,
    ...(spans.some(span => span.timingSource === 'engine_events') ? { hasEngineEventTiming: true } : {}),
    ...(contextUsage ? { contextUsage } : {}),
  };
}

export function liveReplyElapsed(activity: ProjectAgentActivity | undefined, now: number): number | undefined {
  const prior = activity?.priorWorkTrace;
  const started = traceClock(prior?.startedAt ?? activity?.startedAt);
  if (started === undefined) return undefined;
  return Math.max(now - started, prior?.summary.totalDurationMs ?? 0);
}

export function traceFooter(reply: BotReplyRow): ReplyTraceSummary | undefined {
  const current = reply.message;
  if (!current) return undefined;
  const turn = reply.messages.find(message => message.kind === 'agent_turn' && (message.turnId ?? message.id) === current.turnId);
  const aggregate = current.meta.workTrace ?? turn?.meta.workTrace;
  const summary = aggregate?.summary ?? current.meta.traceSummary ?? turn?.meta.traceSummary;
  if (summary?.steps) return summary;
  // The interaction window carries legacy direct steps, not full tool I/O.
  const steps = current.directSteps ?? [];
  if (steps.length) return { steps: steps.length, failures: steps.filter(step => step.status === 'failed' || step.status === 'skipped').length,
    totalDurationMs: summary?.totalDurationMs ?? current.meta.diagnosticTiming?.durationMs };
  return undefined;
}

export function visibleTraceSteps(steps: readonly TraceStep[], filter: TraceFilter, query: string, picked: string | null): TraceStep[] {
  const search = query.trim().toLocaleLowerCase();
  return steps.filter(step => {
    if (step.id === picked) return true;
    if (step.kind === 'model' && !step.failed) return false;
    if (filter === 'failure' && !step.failed || filter === 'thought' && step.kind !== 'thought'
      || filter === 'command' && !(COMMANDS.has(step.name) || COMMANDS.has(step.details?.verb ?? ''))) return false;
    return !search || [step.name, step.text, step.details?.verb, step.details?.commandPreview, step.details?.targetSummary,
      step.details?.errorCode, step.details?.errorSummary].some(part => part?.toLocaleLowerCase().includes(search));
  });
}

/** Hide the filter bar when no sub-filter matches, and fall back stale sub-filters to all. */
export function traceFilterState(steps: readonly TraceStep[], filter: TraceFilter): TraceFilterState {
  const total = visibleTraceSteps(steps, 'all', '', null).length;
  const subOptions: TraceFilterOption[] = [];
  for (const subFilter of TRACE_SUB_FILTERS) {
    const count = visibleTraceSteps(steps, subFilter, '', null).length;
    if (count > 0) subOptions.push({ filter: subFilter, count });
  }
  const options: readonly TraceFilterOption[] = total > 0 && subOptions.length > 0
    ? [{ filter: 'all', count: total }, ...subOptions]
    : [];
  const effectiveFilter: TraceFilter = filter !== 'all' && options.some(option => option.filter === filter)
    ? filter
    : 'all';
  return { total, options, effectiveFilter };
}

export type TraceRow = TraceStep | { readonly kind: 'burst'; readonly id: string; readonly steps: readonly TraceStep[] };
export function traceRows(steps: readonly TraceStep[], fold: boolean): TraceRow[] {
  if (!fold) return [...steps];
  const rows: TraceRow[] = [];
  let burst: TraceStep[] = [];
  const flush = () => {
    if (burst.length >= 2) rows.push({ kind: 'burst', id: `burst:${burst[0].id}`, steps: burst });
    else rows.push(...burst);
    burst = [];
  };
  for (const step of steps) {
    if (burst.length && burst[0].segment !== step.segment) flush();
    if (step.kind === 'tool' && step.status === 'done' && !step.failed
      && (READ_ONLY.has(step.details?.verb ?? '') || READ_ONLY.has(step.name))) burst.push(step);
    else { flush(); rows.push(step); }
  }
  flush();
  return rows;
}

export function traceDuration(ms: number, compact = false): string {
  if (compact && ms < 100) return '<0.1s';
  if (compact && ms < 10_000) return `${(ms / 1_000).toFixed(1)}s`;
  const seconds = Math.floor(ms / 1_000);
  return seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`;
}

/** A list with no measured start keeps the icon against the row padding. */
export function traceHasOffsets(steps: readonly { readonly started?: number }[], started?: number): boolean {
  return steps.some(step => traceOffset(started, step.started) !== undefined);
}

export function traceOffset(start?: number, timestamp?: number): string | undefined {
  if (start === undefined || timestamp === undefined || timestamp < start) return undefined;
  const delta = Math.floor((timestamp - start) / 1_000);
  return `+${String(Math.floor(delta / 60)).padStart(2, '0')}:${String(delta % 60).padStart(2, '0')}`;
}
