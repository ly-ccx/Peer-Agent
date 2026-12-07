import assert from 'node:assert/strict';
import test from 'node:test';
import { replyDetailsFromPage } from './botActivityState.ts';
import { normalizeBotMessage } from './botConversationState.ts';
import { replyTrace } from './replyTraceState.ts';
import { loadReplySegmentChain, replySegmentReason, stitchReplyTraces, CONTINUOUS_TRACE_LIMIT } from './continuousReplyTrace.ts';

const start = Date.parse('2026-12-07T00:00:00Z');

function history(id: string, turnId: string, started: number, outcome: 'yielded' | 'stopped' | 'error' | undefined, previousTurnId?: string) {
  return [
    { id: turnId, kind: 'agent_turn', turnId, createdAt: new Date(started + 4_000).toISOString(),
      meta: {
        diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 4_000, ...(outcome ? { outcome } : {}) },
        ...(previousTurnId ? { workTrace: { startedAt: new Date(started).toISOString(), summary: { steps: 1, failures: 0, totalDurationMs: 4_000 }, previousTurnId } } : {}),
      },
      rounds: [{ toolCalls: [
        { name: 'read_file', toolCallId: 'read', input: { path: '/tmp/a.ts' }, result: { ok: true }, startedAtMs: started + 1_000, endedAtMs: started + 1_200 },
        { name: 'bash', toolCallId: 'shell', input: { command: 'echo hi' }, result: { ok: true }, startedAtMs: started + 2_000, endedAtMs: started + 2_400 },
      ] }] },
    { id, kind: 'agent_reply', turnId, content: 'done', role: 'assistant', createdAt: new Date(started + 4_000).toISOString() },
  ];
}

function row(id: string, turnId: string, started: number, outcome?: 'yielded' | 'stopped' | 'error', previousTurnId?: string) {
  const loaded = replyDetailsFromPage(id, { ok: true, messages: history(id, turnId, started, outcome, previousTurnId) });
  if (!loaded || loaded.type !== 'message') throw new Error(`missing ${id}`);
  return loaded;
}

test('a single slice keeps the original trace and adds no separator', () => {
  const first = row('reply-1', 'turn-1', start, 'yielded');
  const alone = replyTrace(first, start + 4_000);
  const stitched = stitchReplyTraces([first], start + 4_000);
  assert.deepEqual(stitched.trace.steps.map(step => step.id), alone.steps.map(step => step.id));
  assert.equal(stitched.marks.length, 0);
  assert.equal(stitched.trace.toolCount, alone.toolCount);
});

test('yielded slices share one origin and name the continuation before the next slice', () => {
  const first = row('reply-1', 'turn-1', start, 'yielded');
  const second = row('reply-2', 'turn-2', start + 10_000, undefined, 'turn-1');
  const stitched = stitchReplyTraces([first, second], start + 14_000);
  assert.equal(stitched.trace.started, start);
  assert.equal(stitched.trace.toolCount, 4);
  assert.deepEqual(stitched.trace.steps.map(step => step.id), ['0:tool:read', '0:tool:shell', '1:tool:read', '1:tool:shell']);
  assert.equal(stitched.trace.steps[2].started, start + 11_000);
  assert.equal(stitched.marks.length, 1);
  assert.equal(stitched.marks[0].segment, 2);
  assert.equal(stitched.marks[0].reason, 'yielded');
  assert.equal(replySegmentReason(first), 'yielded');
});

test('a clock that restarts still continues after the previous slice', () => {
  const first = row('reply-1', 'turn-1', start, 'stopped');
  const restarted = row('reply-2', 'turn-2', start, undefined, 'turn-1');
  const stitched = stitchReplyTraces([first, restarted], start + 8_000);
  assert.ok((stitched.trace.steps[2].started ?? 0) >= (stitched.trace.steps[1].ended ?? 0));
  assert.equal(stitched.marks[0].reason, 'retry');
  assert.notEqual(stitched.trace.steps[2].started, stitched.trace.steps[0].started);
});

test('the chain walks previous turns, stops at the cap, and stays cycle-safe', async () => {
  const rows = new Map([
    ['turn-3', row('reply-3', 'turn-3', start + 20_000, undefined, 'turn-2')],
    ['turn-2', row('reply-2', 'turn-2', start + 10_000, 'yielded', 'turn-1')],
    ['turn-1', row('reply-1', 'turn-1', start, 'yielded', 'turn-0')],
    ['turn-0', row('reply-0', 'turn-0', start - 10_000, 'yielded')],
  ]);
  const chain = await loadReplySegmentChain({
    currentId: 'turn-3',
    seedIds: ['turn-2'],
    limit: 2,
    read: async id => rows.get(id),
  });
  assert.deepEqual(chain.segments.map(segment => segment.id), ['turn-2', 'turn-3']);
  assert.equal(chain.earlierTurnId, 'turn-1');
  let reads = 0;
  const cyclic = await loadReplySegmentChain({
    currentId: 'a',
    limit: CONTINUOUS_TRACE_LIMIT,
    read: async id => {
      reads += 1;
      const started = id === 'a' ? start + 1_000 : start;
      const previous = id === 'a' ? 'b' : 'a';
      return row(`reply-${id}`, id, started, 'yielded', previous);
    },
  });
  assert.deepEqual(cyclic.segments.map(segment => segment.id).sort(), ['a', 'b']);
  assert.ok(reads < 6);
  const kept = normalizeBotMessage({ id: 'kept', kind: 'agent_turn', meta: { diagnosticTiming: { outcome: 'yielded' } } });
  assert.equal(kept?.meta.diagnosticTiming?.outcome, 'yielded');
});
