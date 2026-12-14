import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import type { ProjectAgentActivity } from '@peer-agent/protocol';
import { normalizeBotMessage } from './botConversationState.ts';
import { relatedReplyDetailIds, type BotReplyRow } from './botReplyContinuity.ts';
import { replyDetailsFromPage } from './botActivityState.ts';
import { activityToolProgress, replyActivityLabel } from './replyActivityLabel.ts';
import { type TraceStep, formatContextUsage, liveReplyElapsed, replyTrace, traceDuration, traceFilterState, traceFooter, traceHasOffsets, traceOffset, traceRows, traceToolDetails, visibleTraceSteps } from './replyTraceState.ts';
import { stitchReplyTraces } from './continuousReplyTrace.ts';

const start = Date.parse('2026-12-04T00:00:00Z');
const active: ProjectAgentActivity = {
  workspaceId: 'w', conversationId: 'c', turnId: 'turn', revision: 1, startedAt: new Date(start).toISOString(),
  replyTo: ['input'], phase: 'tool', replyText: '', segments: [],
};
const plain = normalizeBotMessage({ id: 'plain', kind: 'agent_reply', content: '项目分支已记录。', role: 'assistant' })!;
function reply(message = plain): BotReplyRow {
  return { type: 'reply', id: message.id, message, messages: [message], aliases: [], paragraphs: [], replyTo: [] };
}

test('plain replies retain their message actions without an always-visible Trace summary', () => {
  assert.equal(traceFooter(reply()), undefined);
  assert.deepEqual(traceFooter(reply({ ...plain, meta: { traceSummary: { steps: 20, failures: 3, totalDurationMs: 193_000 } } })),
    { steps: 20, failures: 3, totalDurationMs: 193_000 });
  assert.equal(traceDuration(193_000), '3m 13s');
  assert.equal(traceDuration(18, true), '<0.1s');
});

test('active status shows the governed current command and never picks a finished tool', () => {
  const tool = { kind: 'tool', id: 'call', name: 'bash', status: 'running', trace: { verb: 'bash', commandPreview: 'git worktree list' } } as const;
  const zh = createI18n('zh-CN');
  assert.equal(replyActivityLabel({ ...active, segments: [tool] }, zh), '正在执行 git worktree list');
  assert.doesNotMatch(replyActivityLabel({ ...active, segments: [{ ...tool, status: 'done' }] }, zh) ?? '', /git worktree list/);
});

test('legacy projection extracts real shell, paths, matching counts, MCP targets and failure codes', () => {
  assert.equal(traceToolDetails('bash', { command: '\ncd "/tmp/project" && git status -sb\ngit branch' }, {}, false).commandPreview, 'git status -sb');
  assert.equal(traceToolDetails('read_file', { path: '/tmp/project/crates/lib.rs', start_line: 412, end_line: 424 }, {}, false, '/tmp/project').targetSummary, 'crates/lib.rs:412-424');
  assert.equal(traceToolDetails('read_file', { path: '/Users/admin/.peer-agent/project-runtime/inbox.jsonl' }, {}, false).targetSummary, '.peer-agent/project-runtime/inbox.jsonl');
  assert.equal(traceToolDetails('grep_search', { query: 'worktree' }, { output: { matchCount: 4 } }, false).matchCount, 4);
  assert.equal(traceToolDetails('bash', {}, { exitCode: 128, stderr: 'fatal: invalid ref\nsecond line' }, true).errorCode, 'exit 128');
  assert.equal(traceToolDetails('spawn_session', {}, { error: { code: 'MATTER_REQUIRED', message: '先建立事项' } }, true).errorSummary, '先建立事项');
  const mcp = traceToolDetails('mcp__linear__get_issue', { url: 'https://alice:password@example.test/issue/1?token=KEY' }, {}, false);
  assert.equal(mcp.verb, 'mcp');
  assert.equal(mcp.targetSummary, 'example.test/issue/1');
});

test('recorded spans interleave with tool receipts. Search, failure filtering and burst disclosure preserve identity', () => {
  const history = [
    { id: 'turn', kind: 'agent_turn', turnId: 'turn', createdAt: new Date(start + 193_000).toISOString(),
      meta: { diagnosticTiming: { startedAt: new Date(start).toISOString(), durationMs: 193_000 } },
      traceModelSpans: [{ startedAtMs: start, endedAtMs: start + 8_000, durationMs: 8_000, text: '核对基线' }],
      rounds: [{ text: 'PRIVATE_REASONING_MUST_NOT_RENDER', toolCalls: [
        { name: 'read_file', toolCallId: 'read', input: { path: '/tmp/repo/lib.rs' }, result: { ok: true }, startedAtMs: start + 8_000, endedAtMs: start + 8_016 },
        { name: 'grep_search', toolCallId: 'grep', input: { query: 'turn' }, result: { ok: true, matchCount: 2 }, startedAtMs: start + 9_000, endedAtMs: start + 9_200 },
        { name: 'bash', toolCallId: 'shell', input: { command: 'git status' }, result: { ok: false, exitCode: 128 }, startedAtMs: start + 10_000, endedAtMs: start + 10_100 },
      ] }] },
    { id: 'answer', kind: 'agent_reply', turnId: 'turn', content: '已核对。', role: 'assistant' },
  ];
  const row = replyDetailsFromPage('answer', { ok: true, messages: history });
  assert.equal(row?.type, 'message');
  if (!row || row.type !== 'message') throw new Error('no reply');
  const trace = replyTrace(row, start + 193_000, '/tmp/repo');
  assert.deepEqual(trace.steps.map(step => step.id), ['model:0', 'tool:read', 'tool:grep', 'tool:shell']);
  assert.equal(trace.modelTime, 8_000);
  assert.equal(trace.toolTime, 316);
  assert.equal(trace.total, 193_000);
  assert.equal(traceOffset(trace.started, trace.steps[1].started), '+00:08');
  assert.doesNotMatch(JSON.stringify(trace), /PRIVATE_REASONING_MUST_NOT_RENDER/);
  const all = visibleTraceSteps(trace.steps, 'all', '', null);
  assert.deepEqual(traceRows(all, true).map(step => step.kind), ['thought', 'burst', 'tool']);
  assert.deepEqual(traceRows(all, false).map(step => step.id), trace.steps.map(step => step.id));
  const spawn: TraceStep = { id: 'tool:spawn', kind: 'tool', name: 'spawn_session', text: '', details: { verb: 'spawn' } };
  assert.deepEqual(visibleTraceSteps([...trace.steps, spawn], 'command', '', null).map(step => step.id), ['tool:shell', 'tool:spawn']);
  assert.deepEqual(visibleTraceSteps(trace.steps, 'failure', '128', null).map(step => step.id), ['tool:shell']);
  assert.deepEqual(visibleTraceSteps(trace.steps, 'all', '', 'tool:grep').find(step => step.id === 'tool:grep'), trace.steps[2]);
});

test('a turn-ending error does not mark earlier successful ACP steps failed', () => {
  const history = [
    { id: 'turn', kind: 'agent_turn', turnId: 'turn', createdAt: new Date(start + 1_800).toISOString(),
      traceModelSpans: [{ startedAtMs: start, endedAtMs: start + 900, durationMs: 900, text: '先读仓库' }],
      meta: { diagnosticTiming: { startedAt: new Date(start).toISOString(), durationMs: 1_800 } },
      rounds: [{ toolCalls: [
        ...[0, 1, 2, 3].map(index => ({ name: 'read_file', toolCallId: `read-${index}`, input: { path: `file-${index}.txt` },
          result: { status: index % 2 === 0 ? 'success' : 'completed' }, startedAtMs: start + 1_000 + index * 100,
          endedAtMs: start + 1_040 + index * 100, durationMs: 40 })),
        { name: 'peer_control/memory_read', toolCallId: 'mem-1', input: { toolName: 'memory_read' },
          result: { status: 'failed', error: 'user denied permission' }, startedAtMs: start + 1_600,
          endedAtMs: start + 1_680, durationMs: 80 },
      ] }] },
    { id: 'answer', kind: 'agent_reply', turnId: 'turn', role: 'assistant', content: '',
      cards: [{ cardId: 'card', kind: 'agent_unavailable', content: '工具未获权限，这一轮被中断。' }] },
  ];
  const row = replyDetailsFromPage('answer', { ok: true, messages: history });
  assert.ok(row && row.type === 'message');
  const trace = replyTrace(row, start + 1_800, '/repo');
  const tools = trace.steps.filter(step => step.kind === 'tool');
  assert.equal(tools.length, 5);
  assert.deepEqual(tools.slice(0, 4).map(step => step.status), ['done', 'done', 'done', 'done']);
  assert.equal(tools[4]?.status, 'failed');
  assert.equal(trace.failures, 1);
  assert.equal(trace.modelTime, 900);
  assert.equal(trace.toolTime, 240);
  assert.equal(traceHasOffsets(tools, trace.started), true);
  assert.equal(traceHasOffsets(tools.map(step => ({ ...step, started: undefined })), undefined), false);
});

test('old rounds without timing expose no guessed offset, duration, or model attribution', () => {
  const row = replyDetailsFromPage('answer', { ok: true, messages: [
    { id: 'turn', kind: 'agent_turn', turnId: 'turn', rounds: [{ toolCalls: [{ name: 'mcp__linear__get_issue', input: {}, result: { ok: true } }] }] },
    { id: 'answer', kind: 'agent_reply', turnId: 'turn', role: 'assistant', content: 'done' },
  ] });
  assert.ok(row && row.type === 'message');
  const trace = replyTrace(row, start);
  assert.equal(trace.total, undefined);
  assert.equal(trace.modelTime, undefined);
  assert.equal(trace.toolTime, undefined);
  assert.equal(traceOffset(trace.started, trace.steps[0].started), undefined);
  assert.equal(trace.steps[0].name, 'mcp__linear__get_issue');
});

test('three work slices preserve progress across reconnect and expose a stopped predecessor chain', () => {
  const startedAt = new Date(start).toISOString();
  const first = { ...active, turnId: 'slice-1', workId: 'work', phase: 'thinking' as const,
    segments: [{ kind: 'tool' as const, name: 'read_file', id: 'repeat', status: 'done' as const }] };
  const second: ProjectAgentActivity = { ...first, turnId: 'slice-2', startedAt: new Date(start + 1100).toISOString(),
    priorWorkTrace: { startedAt, previousTurnId: first.turnId, summary: { steps: 1, failures: 0, totalDurationMs: 1000 } },
    // A repeated tool ID can belong to a distinct turn. Duplicate snapshots of this slice count once.
    segments: Array(2).fill({ kind: 'tool', name: 'read_file', id: 'repeat', status: 'error' }) };
  const third: ProjectAgentActivity = { ...second, turnId: 'slice-3', startedAt: new Date(start + 2400).toISOString(), segments: [],
    priorWorkTrace: { startedAt, previousTurnId: second.turnId, summary: { steps: 2, failures: 1, totalDurationMs: 2200 } } };
  const zh = createI18n('zh-CN');
  assert.deepEqual([first, second, third].map(activity => activityToolProgress(activity)),
    [{ steps: 1, failures: 0 }, { steps: 2, failures: 1 }, { steps: 2, failures: 1 }]);
  assert.equal(replyActivityLabel(third, zh, { includeProgress: true }), '正在整理思路 · 已推进 2 步');
  assert.equal(liveReplyElapsed(third, start + 2500), 2500);
  assert.equal(liveReplyElapsed(third, start + 2000), 2200);

  const workTrace = { ...third.priorWorkTrace!, summary: { steps: 2, failures: 1, totalDurationMs: 2700 } };
  const stopped = normalizeBotMessage({ id: 'stop-3', kind: 'system_card', turnId: third.turnId,
    cards: [{ cardId: 'card:agent_stopped:slice-3', kind: 'agent_stopped', resolvedState: 'open' }],
    meta: { workTrace, traceSummary: { steps: 0, failures: 0, totalDurationMs: 300 } } })!;
  assert.equal(traceFooter(reply(stopped))?.steps, 2);
  assert.equal(traceFooter(reply(stopped))?.failures, 1);
  assert.equal(traceFooter(reply(stopped))?.totalDurationMs, 2700);
  assert.deepEqual(relatedReplyDetailIds(reply(stopped), third.turnId), ['slice-2']);

  const details = replyDetailsFromPage(second.turnId, { ok: true, processMessageId: second.turnId, messages: [{
    id: second.turnId, turnId: second.turnId, kind: 'agent_turn',
    meta: { workTrace: { ...workTrace, previousTurnId: first.turnId } },
    rounds: [{ toolCalls: [{ name: 'read_file', toolCallId: 'repeat', result: { ok: false } }] }],
  }] });
  assert.ok(details?.type === 'message');
  assert.equal(details.processTurn?.meta.workTrace?.previousTurnId, first.turnId);
  assert.equal(replyTrace(details, start + 2500).steps[0]?.id, 'tool:repeat');
});

test('replyTrace extracts and formats runtimeContextUsage and preserves it across stitched segments', () => {
  const history = [
    {
      id: 'turn-ctx', kind: 'agent_turn', turnId: 'turn-ctx', createdAt: new Date(start + 4_000).toISOString(),
      meta: {
        diagnosticTiming: { startedAt: new Date(start).toISOString(), durationMs: 4_000 },
        runtimeContextUsage: { used: 18_400, size: 128_000 },
      },
      rounds: [],
    },
    { id: 'reply-ctx', kind: 'agent_reply', turnId: 'turn-ctx', role: 'assistant', content: 'done' },
  ];
  const row = replyDetailsFromPage('reply-ctx', { ok: true, messages: history });
  assert.ok(row && row.type === 'message');
  const trace = replyTrace(row, start + 4_000);
  assert.deepEqual(trace.contextUsage, { used: 18_400, size: 128_000 });
  assert.equal(formatContextUsage(trace.contextUsage!), '18.4k / 128k');
  assert.equal(formatContextUsage({ used: 850 }), '850');
  assert.equal(formatContextUsage({ used: 1_200_000, size: 2_000_000 }), '1.2M / 2M');

  const stitched = stitchReplyTraces([
    { type: 'message', message: plain },
    row,
  ], start + 4_000);
  assert.deepEqual(stitched.trace.contextUsage, { used: 18_400, size: 128_000 });

  const zeroRow = replyDetailsFromPage('reply-zero', {
    ok: true,
    messages: [{ id: 'reply-zero', kind: 'agent_reply', role: 'assistant', content: 'ok', meta: { runtimeContextUsage: { used: 0, size: 0 } } }],
  });
  assert.ok(zeroRow && zeroRow.type === 'message');
  assert.equal(replyTrace(zeroRow, start).contextUsage, undefined);
});

test('external spans extend on the display clock and keep their coordinates when saved', () => {
  const closed = { id: 3, timingSource: 'engine_events', startedAtMs: start, endedAtMs: start + 1_500, durationMs: 1_500 } as const;
  const open = { id: 8, timingSource: 'engine_events', startedAtMs: start + 2_100, durationMs: 0, inProgress: true } as const;
  const live = { type: 'activity', id: active.turnId, activity: { ...active, modelSpans: [closed, open] } } as const;
  const early = replyTrace(live, start + 3_000);
  const late = replyTrace(live, start + 4_000);
  assert.equal(early.modelTime, 2_400);
  assert.equal(late.modelTime, 3_400);
  assert.equal(late.hasEngineEventTiming, true);
  assert.equal(late.steps[1].id, 'model:8');
  assert.equal(late.steps[1].ended, start + 4_000);
  assert.equal(late.steps[1].inProgress, true);

  const settled = {
    ...open, inProgress: false, endedAtMs: start + 4_000, durationMs: 1_900,
  };
  const row = replyDetailsFromPage('answer', { ok: true, messages: [
    { id: 'turn', kind: 'agent_turn', meta: { diagnosticTiming: { startedAt: active.startedAt,
      durationMs: 4_000, modelSpans: [closed, settled] } } },
    { id: 'answer', kind: 'agent_reply', turnId: 'turn', role: 'assistant', content: 'Ready.' },
  ] });
  assert.ok(row && row.type === 'message');
  const history = replyTrace(row, start + 10_000);
  assert.equal(history.hasEngineEventTiming, true);
  assert.equal(history.modelTime, late.modelTime);
  assert.equal(history.total, late.total);
  assert.deepEqual(history.steps.map(step => [step.id, step.started, step.ended]),
    late.steps.map(step => [step.id, step.started, step.ended]));
  assert.equal(history.steps[1].inProgress, undefined);
});

test('engine timing copy describes inference in both supported languages', () => {
  assert.equal(createI18n('zh-CN').t('projectAgent.trace.engineEventTiming'), '模型分段按引擎事件与工具间隙推导');
  assert.equal(createI18n('en-US').t('projectAgent.trace.engineEventTiming'), 'Model spans derived from engine events and tool gaps');
});

test('a terminal failure with zero recorded steps has no inline trace', () => {
  const failed = normalizeBotMessage({
    id: 'host-error', kind: 'system_card', role: 'assistant',
    cards: [{ kind: 'agent_unavailable', cardId: 'host-error-card' }],
    meta: { traceSummary: { steps: 0, failures: 1, totalDurationMs: 0 } },
  })!;
  assert.equal(traceFooter(reply(failed)), undefined);
});

test('ACP denied steps use shared safe diagnostics and hide arbitrary input and output previews', () => {
  const denial = {
    denialReasonCode: 'protected_payload_denied', deniedTool: 'file_edit', deniedToolName: 'write_file',
    deniedTargetCategory: 'credential_payload', deniedTargetSummary: 'docs/guide.md',
  } as const;
  const raw = {
    ok: false, status: 'denied', denial, error: '/tmp/from-error.md',
  };
  const [saved] = replyTrace({
    type: 'message', message: plain, processRounds: [{ text: '', toolCalls: [{
      name: '/tmp/private.md', toolCallId: 'edit', input: { path: '/tmp/private.md', diff: 'not displayable' },
      result: raw, durationMs: 22, trace: { verb: 'ignored', status: 'failed', errorCode: denial.denialReasonCode },
    }] }],
  }, start).steps;
  const [live] = replyTrace({
    type: 'activity', activity: { ...active, segments: [{
      kind: 'tool', id: 'edit', name: '/tmp/private.md', status: 'error', durationMs: 22,
      input: { text: '/tmp/private.md', truncated: false, redacted: false },
      result: { text: JSON.stringify(raw), truncated: false, redacted: false },
    }] },
  }, start).steps;
  for (const step of [saved, live]) {
    assert.equal(step?.name, 'write_file');
    assert.equal(step?.status, 'failed');
    assert.equal(step?.duration, 22);
    assert.deepEqual(step?.denial, denial);
    assert.equal(step?.details?.targetSummary, 'docs/guide.md');
    assert.equal(step?.details?.errorCode, undefined);
    assert.equal(step?.input, undefined);
    assert.equal(step?.output, undefined);
    assert.doesNotMatch(JSON.stringify(step), /\/tmp\/|not displayable/);
  }
});

test('traceFilterState hides the filter bar without sub-filters and falls back stale selections to all', () => {
  const read: TraceStep = { id: 'tool:read', kind: 'tool', name: 'read_file', text: '', status: 'done', details: { verb: 'read' } };
  const edit: TraceStep = { id: 'tool:edit', kind: 'tool', name: 'edit_file', text: '', status: 'done', details: { verb: 'edit' } };
  const modelSpan: TraceStep = { id: 'model:0', kind: 'model', name: 'model', text: '' };
  const failedEdit: TraceStep = { id: 'tool:fail', kind: 'tool', name: 'edit_file', text: '', status: 'failed', failed: true, details: { verb: 'edit' } };
  const command: TraceStep = { id: 'tool:bash', kind: 'tool', name: 'bash', text: '', status: 'done', details: { verb: 'bash' } };
  const thought: TraceStep = { id: 'model:thought', kind: 'thought', name: 'model', text: '核对步骤' };

  assert.deepEqual(traceFilterState([], 'all'), { total: 0, options: [], effectiveFilter: 'all' });
  assert.deepEqual(traceFilterState([], 'failure'), { total: 0, options: [], effectiveFilter: 'all' });
  assert.deepEqual(traceFilterState([modelSpan], 'thought'), { total: 0, options: [], effectiveFilter: 'all' });

  assert.deepEqual(traceFilterState([read, edit], 'all'), { total: 2, options: [], effectiveFilter: 'all' });
  assert.deepEqual(traceFilterState([read, edit], 'failure'), { total: 2, options: [], effectiveFilter: 'all' });
  assert.deepEqual(traceFilterState([read, edit], 'command'), { total: 2, options: [], effectiveFilter: 'all' });
  assert.deepEqual(traceFilterState([read, edit], 'thought'), { total: 2, options: [], effectiveFilter: 'all' });

  assert.deepEqual(traceFilterState([read, failedEdit], 'failure'), {
    total: 2,
    options: [{ filter: 'all', count: 2 }, { filter: 'failure', count: 1 }],
    effectiveFilter: 'failure',
  });
  assert.deepEqual(traceFilterState([read, command], 'command'), {
    total: 2,
    options: [{ filter: 'all', count: 2 }, { filter: 'command', count: 1 }],
    effectiveFilter: 'command',
  });
  assert.deepEqual(traceFilterState([read, thought], 'thought'), {
    total: 2,
    options: [{ filter: 'all', count: 2 }, { filter: 'thought', count: 1 }],
    effectiveFilter: 'thought',
  });

  // Stale selected sub-filter falls back to all when another sub-filter remains or disappears.
  assert.deepEqual(traceFilterState([read, command], 'failure'), {
    total: 2,
    options: [{ filter: 'all', count: 2 }, { filter: 'command', count: 1 }],
    effectiveFilter: 'all',
  });
  assert.deepEqual(traceFilterState([read, failedEdit, command, thought], 'command'), {
    total: 4,
    options: [
      { filter: 'all', count: 4 },
      { filter: 'failure', count: 1 },
      { filter: 'command', count: 1 },
      { filter: 'thought', count: 1 },
    ],
    effectiveFilter: 'command',
  });
});

test('pre-prompt failure reload shows elapsed time without model attribution or guessed history', async () => {
  const { protocolTimeoutDetail } = await import('./recoveryPresentation.ts');
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  for (const known of [true, false]) {
    const timeout = known ? { method: 'session/load', phase: 'response', elapsed_ms: 5004, budget_ms: 5000, stderr: 'secret' } : undefined;
    const history = [
      { id: 'err', kind: 'system_card', role: 'assistant', turnId: 'turn', card: 'agent_unavailable',
        meta: { errorCode: 'runtime_protocol_timeout', diagnostic: { timeout } },
        cards: [{ kind: 'agent_unavailable', cardId: 'err', content: '暂时不可用 / unavailable' }] },
      { id: 'turn', kind: 'agent_turn', turnId: 'turn', rounds: [{ toolCalls: [] }],
        meta: { diagnosticTiming: { outcome: 'error', ...(known && { startedAt: new Date(start).toISOString(), durationMs: 5347, modelSpans: [] }) } } },
    ];
    const row = replyDetailsFromPage('err', { ok: true, messages: history });
    if (!row || row.type !== 'message') throw new Error('no card');
    const trace = replyTrace(row, start + 8000);
    assert.equal(trace.total, known ? 5347 : undefined);
    assert.deepEqual(trace.steps, []);
    if (trace.total) assert.deepEqual([0, trace.total / 2, trace.total].map(n => traceDuration(n)), ['0s', '2s', '5s']);
    const card = row.message.cards[0];
    assert.equal(protocolTimeoutDetail(card, zh), known ? '外部执行引擎恢复会话超时（session/load，等待 5.0 秒，限时 5 秒）' : '外部执行引擎响应超时（阶段未知）');
    assert.equal(protocolTimeoutDetail(card, en), known ? 'External engine timed out while resuming session (session/load, waited 5.0s, limit 5s)' : 'External engine timed out (stage unavailable)');
  }
});

test('two ACP timeout stages stay ordered and untrusted methods are never displayed', async () => {
  const { protocolTimeoutDetail } = await import('./recoveryPresentation.ts');
  const stage = { phase: 'response', budget_ms: 15000, elapsed_ms: 15005 };
  const read = (method: string) => normalizeBotMessage({
    id: 'err', kind: 'system_card', cards: [{ cardId: 'err', kind: 'agent_unavailable', content: 'runtime_protocol_timeout' }],
    meta: { errorCode: 'runtime_protocol_timeout', diagnostic: {
      restoreTimeout: { ...stage, method: 'session/resume' }, timeout: { ...stage, method },
    } },
  })!.cards[0];
  const en = createI18n('en-US');
  assert.match(protocolTimeoutDetail(read('session/new'), en)!, /session\/resume.*limit 15s\)\n.*session\/new/);
  assert.doesNotMatch(protocolTimeoutDetail(read('external stderr'), en)!, /stderr/);
});
