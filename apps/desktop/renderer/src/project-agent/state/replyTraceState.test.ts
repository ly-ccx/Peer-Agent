import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import type { ProjectAgentActivity } from '@peer-agent/protocol';
import { normalizeBotMessage } from './botConversationState.ts';
import type { BotReplyRow } from './botReplyContinuity';
import { replyDetailsFromPage } from './botActivityState.ts';
import { replyActivityLabel } from './replyActivityLabel.ts';
import { type TraceStep, replyTrace, traceDuration, traceFooter, traceOffset, traceRows, traceToolDetails, visibleTraceSteps } from './replyTraceState.ts';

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
