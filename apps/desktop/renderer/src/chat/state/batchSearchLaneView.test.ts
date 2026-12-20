import assert from 'node:assert/strict';
import test from 'node:test';
import { buildBatchSearchView, lanePhaseLabel } from './batchSearchLaneView.ts';

test('running state: no result yet → lanes from args.queries shown as running', () => {
  const view = buildBatchSearchView(
    { queries: [{ id: 'a', label: 'lane A', query: 'foo' }, { query: 'bar' }] },
    undefined,
  );
  assert.equal(view.status, 'running');
  assert.equal(view.lanes.length, 2);
  assert.equal(view.lanes[0].laneId, 'a');
  assert.equal(view.lanes[0].label, 'lane A');
  assert.equal(view.lanes[0].phase, 'running');
  assert.equal(view.lanes[1].laneId, 'lane-2');
  assert.equal(view.lanes[1].phase, 'running');
});

test('completed state: result.lanes overrides base lanes by laneId (latest wins)', () => {
  const result = JSON.stringify({
    status: 'success',
    lanes: [
      { id: 'a', status: 'completed', matchCount: 3 },
      { id: 'b', status: 'completed', matchCount: 0 },
    ],
    aggregated: {
      totalUniqueMatches: 3,
      truncated: false,
      matches: [{ path: 'x.ts', line: 1, text: 'hit', hitCount: 1, laneIds: ['a'] }],
    },
  });
  const view = buildBatchSearchView(
    { queries: [{ id: 'a', label: 'lane A', query: 'foo' }, { id: 'b', label: 'lane B', query: 'bar' }] },
    result,
  );
  assert.equal(view.status, 'success');
  const a = view.lanes.find((l) => l.laneId === 'a');
  assert.equal(a?.phase, 'completed');
  assert.equal(a?.resultCount, 3);
  assert.equal(a?.label, 'lane A'); // base label preserved
  assert.equal(view.aggregate?.totalUniqueMatches, 3);
  assert.equal(view.aggregate?.matches[0].path, 'x.ts');
});

test('wrapped result: outputPreview envelope drills down and completed→success', () => {
  // 后端能力包裹层：真实 lanes/aggregated/status 在 outputPreview 内层，
  // 且 envelope.status 为 'completed'。回归用例守护「lane 卡死在 searching」。
  const result = JSON.stringify({
    kind: 'local_capability_result_ref',
    tool: 'batch_search',
    status: 'completed',
    outputPreview: {
      status: 'success',
      lanes: [
        { id: 'a', status: 'completed', matchCount: 3 },
        { id: 'b', status: 'completed', matchCount: 0 },
      ],
      aggregated: {
        totalUniqueMatches: 3,
        truncated: false,
        matches: [{ path: 'x.ts', line: 1, text: 'hit', hitCount: 1, laneIds: ['a'] }],
      },
    },
  });
  const view = buildBatchSearchView(
    { queries: [{ id: 'a', label: 'lane A', query: 'foo' }, { id: 'b', label: 'lane B', query: 'bar' }] },
    result,
  );
  assert.equal(view.status, 'success');
  const a = view.lanes.find((l) => l.laneId === 'a');
  assert.equal(a?.phase, 'completed');
  assert.equal(a?.resultCount, 3);
  assert.equal(view.aggregate?.totalUniqueMatches, 3);
});

test('bare envelope status completed (no inner status) normalizes to success', () => {
  // 兜底：历史「裸结构」可能直接以 completed 表达终态而无内层 success。
  const result = {
    status: 'completed',
    lanes: [{ id: 'a', status: 'completed', matchCount: 1, query: 'q' }],
    aggregated: { totalUniqueMatches: 1, matches: [] },
  };
  const view = buildBatchSearchView({ queries: [{ id: 'a', query: 'q' }] }, result);
  assert.equal(view.status, 'success');
  assert.equal(view.lanes[0].phase, 'completed');
});

test('partial state: failed lane carries errorMessage', () => {
  const result = {
    status: 'partial',
    lanes: [
      { id: 'a', status: 'completed', matchCount: 2 },
      { id: 'b', status: 'failed', matchCount: 0, errorMessage: 'boom' },
    ],
    aggregated: { totalUniqueMatches: 2, truncated: false, matches: [] },
  };
  const view = buildBatchSearchView({ queries: [{ id: 'a', query: 'x' }, { id: 'b', query: 'y' }] }, result);
  assert.equal(view.status, 'partial');
  const b = view.lanes.find((l) => l.laneId === 'b');
  assert.equal(b?.phase, 'failed');
  assert.equal(b?.errorMessage, 'boom');
});

test('blocked state surfaces as blocked status', () => {
  const view = buildBatchSearchView(
    { queries: [{ id: 'a', query: 'x' }] },
    JSON.stringify({ status: 'blocked', reason: 'queries must be a non-empty array' }),
  );
  assert.equal(view.status, 'blocked');
});

test('lane appearing only in result (not in args) is still included', () => {
  const view = buildBatchSearchView(
    { queries: [] },
    { status: 'success', lanes: [{ id: 'z', status: 'completed', matchCount: 1, query: 'q' }], aggregated: { totalUniqueMatches: 1, matches: [] } },
  );
  assert.equal(view.lanes.length, 1);
  assert.equal(view.lanes[0].laneId, 'z');
});

test('malformed non-empty settled result string never regresses to running', () => {
  const view = buildBatchSearchView({ queries: [{ id: 'a', query: 'x' }] }, 'not-json{');
  assert.equal(view.status, 'failed');
  assert.equal(view.lanes[0].phase, 'failed');
});

test('lanePhaseLabel localizes completed phase', () => {
  assert.equal(lanePhaseLabel('completed', true), '已检索');
  assert.equal(lanePhaseLabel('completed', false), 'done');
  assert.equal(lanePhaseLabel('running', true), '检索中');
});

test('offloaded Rust local_tool_result_ref recovers status, complete lanes, and never hangs in running', () => {
  const truncatedPreview = '{"status":"success","laneCount":4,"completedCount":4,"failedCount":0,"lanes":[{"id":"lane-1","label":"available_commands","query":"available_commands","status":"completed","matchCount":3,"truncated":false},{"id":"lane-2","label":"mcp_servers","query":"mcp_servers","status":"completed","matchCount":7,"truncated":false},{"id":"lane-3","label":"skill","query":"skill","status":"comple';
  const view = buildBatchSearchView(
    {
      queries: [
        { id: 'lane-1', label: 'available_commands', query: 'available_commands' },
        { id: 'lane-2', label: 'mcp_servers', query: 'mcp_servers' },
        { id: 'lane-3', label: 'skill', query: 'skill' },
        { id: 'lane-4', label: 'acp', query: 'acp' },
      ],
    },
    JSON.stringify({
      kind: 'local_tool_result_ref',
      chars: 6591,
      preview: truncatedPreview,
      truncated: true,
      envelopeStatus: 'success',
    }),
  );
  assert.equal(view.status, 'success');
  assert.equal(view.lanes.length, 4);
  assert.equal(view.lanes[0].phase, 'completed');
  assert.equal(view.lanes[0].resultCount, 3);
  assert.equal(view.lanes[1].phase, 'completed');
  assert.equal(view.lanes[1].resultCount, 7);
  // Lanes cut off by preview truncation settle to completed instead of pending/running.
  assert.equal(view.lanes[2].phase, 'completed');
  assert.equal(view.lanes[3].phase, 'completed');
  assert.equal(view.aggregate?.totalUniqueMatches, 10);
  assert.equal(view.aggregate?.truncated, true);
});

test('failed/blocked batch_search without lanes settles all lanes with error reason', () => {
  const view = buildBatchSearchView(
    { queries: [{ id: 'a', query: 'x' }, { id: 'b', query: 'y' }] },
    JSON.stringify({ status: 'blocked', reason: 'tool_arguments_invalid' }),
  );
  assert.equal(view.status, 'blocked');
  assert.equal(view.lanes[0].phase, 'failed');
  assert.equal(view.lanes[0].errorMessage, 'tool_arguments_invalid');
  assert.equal(view.lanes[1].phase, 'failed');
});

test('live Rust stream outer envelope with outputPreview metadata shell resolves output lanes as completed', () => {
  const envelope = JSON.stringify({
    toolCallId: 'call_live_59_a',
    capabilityId: 'local.search.aggregate',
    status: 'success',
    output: {
      status: 'success',
      laneCount: 2,
      completedCount: 2,
      failedCount: 0,
      lanes: [
        { id: 'lane-1', label: 'deliveryContract', query: 'deliveryContract', status: 'completed', matchCount: 5 },
        { id: 'lane-2', label: 'contract_missing', query: 'contract_missing', status: 'completed', matchCount: 3 },
      ],
      aggregated: {
        totalUniqueMatches: 8,
        truncated: false,
        matches: [{ path: 'crates/peer-project-agent/src/matter/contract.rs', line: 48, text: 'deliveryContract', hitCount: 2, laneIds: ['lane-1'] }],
      },
    },
    outputPreview: { kind: 'json' },
  });
  const view = buildBatchSearchView(
    {
      queries: [
        { id: 'lane-1', label: 'deliveryContract', query: 'deliveryContract' },
        { id: 'lane-2', label: 'contract_missing', query: 'contract_missing' },
      ],
    },
    envelope,
  );
  assert.equal(view.status, 'success');
  assert.equal(view.lanes.length, 2);
  assert.equal(view.lanes[0].phase, 'completed');
  assert.equal(view.lanes[0].resultCount, 5);
  assert.equal(view.lanes[1].phase, 'completed');
  assert.equal(view.lanes[1].resultCount, 3);
  assert.equal(view.aggregate?.totalUniqueMatches, 8);
});

test('live Rust stream outer envelope with offloaded local_tool_result_ref recovers all 4 lanes and totalUniqueMatches', () => {
  const truncatedPreview = '{"status":"success","laneCount":4,"completedCount":4,"failedCount":0,"lanes":['
    + '{"id":"lane-1","label":"deliveryContract","query":"deliveryContract","status":"completed","matchCount":24,"truncated":false},'
    + '{"id":"lane-2","label":"matter","query":"matter","status":"completed","matchCount":31,"truncated":false},'
    + '{"id":"lane-3","label":"架构改版","query":"架构改版","status":"completed","matchCount":12,"truncated":false},'
    + '{"id":"lane-4","label":"spec.md","query":"spec.md","status":"completed","matchCount":19,"truncated":false}'
    + '],"aggregated":{"totalUniqueMatches":86,"truncated":true,"matches":[{"path":"a.md","line":1,"text":"x';
  const envelope = JSON.stringify({
    toolCallId: 'call_live_59_b',
    capabilityId: 'local.search.aggregate',
    status: 'success',
    output: {
      kind: 'local_tool_result_ref',
      chars: 28412,
      preview: truncatedPreview,
      truncated: true,
    },
    outputPreview: { kind: 'json' },
  });
  const view = buildBatchSearchView(
    {
      queries: [
        { id: 'lane-1', label: 'deliveryContract', query: 'deliveryContract' },
        { id: 'lane-2', label: 'matter', query: 'matter' },
        { id: 'lane-3', label: '架构改版', query: '架构改版' },
        { id: 'lane-4', label: 'spec.md', query: 'spec.md' },
      ],
    },
    envelope,
  );
  assert.equal(view.status, 'success');
  assert.deepEqual(view.lanes.map((l) => l.phase), ['completed', 'completed', 'completed', 'completed']);
  assert.equal(view.aggregate?.totalUniqueMatches, 86);
});

test('stream-truncated Rust tool-result JSON string recovers settled lanes and never hangs in running', () => {
  const fullEnvelope = JSON.stringify({
    toolCallId: 'call_trunc',
    capabilityId: 'local.search.aggregate',
    status: 'success',
    output: {
      kind: 'local_tool_result_ref',
      preview: '{"status":"success","lanes":[{"id":"a","status":"completed","matchCount":4},{"id":"b","status":"completed","matchCount":9}],"aggregated":{"totalUniqueMatches":13,"matches":[]}}',
    },
    outputPreview: { kind: 'json' },
  });
  const streamTruncated = `${fullEnvelope.slice(0, fullEnvelope.length - 40)}… [truncated at 16384 chars at 210ms]`;
  const view = buildBatchSearchView(
    { queries: [{ id: 'a', query: 'foo' }, { id: 'b', query: 'bar' }] },
    streamTruncated,
  );
  assert.equal(view.status, 'success');
  assert.deepEqual(view.lanes.map((l) => l.phase), ['completed', 'completed']);
  assert.equal(view.aggregate?.totalUniqueMatches, 13);
});

test('outer Rust failed and denied envelopes map to failed and blocked with error details', () => {
  const failed = buildBatchSearchView(
    { queries: [{ id: 'a', query: 'foo' }] },
    JSON.stringify({
      toolCallId: 'call_err',
      capabilityId: 'local.search.aggregate',
      status: 'failed',
      error: { code: 'SEARCH_FAILED', message: 'ripgrep unavailable' },
      outputPreview: { kind: 'json' },
    }),
  );
  assert.equal(failed.status, 'failed');
  assert.equal(failed.lanes[0].phase, 'failed');
  assert.equal(failed.lanes[0].errorMessage, 'ripgrep unavailable');

  const denied = buildBatchSearchView(
    { queries: [{ id: 'a', query: 'foo' }] },
    JSON.stringify({
      toolCallId: 'call_deny',
      capabilityId: 'local.search.aggregate',
      status: 'denied',
      error: { code: 'PERMISSION_DENIED', message: 'search denied by policy' },
      outputPreview: { kind: 'json' },
    }),
  );
  assert.equal(denied.status, 'blocked');
  assert.equal(denied.lanes[0].phase, 'failed');
  assert.equal(denied.lanes[0].errorMessage, 'search denied by policy');
});
