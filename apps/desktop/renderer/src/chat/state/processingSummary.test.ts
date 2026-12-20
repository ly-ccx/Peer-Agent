import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { buildProcessingSummary, calculateToolWallClockMs } from './processingSummary.ts';
import type { SegmentGroup, ToolCallLegacy } from './types.ts';

describe('buildProcessingSummary', () => {
  it('labels a completed turn duration as total time', () => {
    assert.equal(buildProcessingSummary([], 51_000, false, true), '总耗时 51s');
    assert.equal(buildProcessingSummary([], 51_000, false, false), 'Total time 51s');
  });

  it('does not present an in-progress turn as completed', () => {
    assert.equal(buildProcessingSummary([], 51_000, true, true), '正在思考');
    assert.equal(buildProcessingSummary([], 51_000, true, false), 'Thinking');
  });

  it('shows de-duplicated tool wall-clock time', () => {
    const tools: ToolCallLegacy[] = [
      { tool: 'a', args: {}, result: 'a', startedAtMs: 1_000, endedAtMs: 6_000, durationMs: 5_000 },
      { tool: 'b', args: {}, result: 'b', startedAtMs: 3_000, endedAtMs: 8_000, durationMs: 5_000 },
      { tool: 'c', args: {}, result: 'c', startedAtMs: 10_000, endedAtMs: 12_000, durationMs: 2_000 },
    ];
    const groups: SegmentGroup[] = [{ type: 'tool-call-group', calls: tools }];
    assert.equal(calculateToolWallClockMs(tools), 9_000);
    assert.equal(buildProcessingSummary(groups, 51_000, false, true), '总耗时 51s · 工具 9.0s');
  });

  it('ignores running and legacy duration-only calls in wall-clock aggregation', () => {
    const tools: ToolCallLegacy[] = [
      { tool: 'running', args: {}, startedAtMs: 1_000 },
      { tool: 'legacy', args: {}, durationMs: 4_000 },
    ];
    assert.equal(calculateToolWallClockMs(tools), 0);
  });

  it('counts failed calls as results and identifies the call without a result', () => {
    const calls: ToolCallLegacy[] = Array.from({ length: 79 }, (_, index) => ({
      tool: 'git_query',
      args: {},
      result: JSON.stringify({ status: index < 26 ? 'failed' : 'success' }),
    }));
    calls.push({ tool: 'git_query', args: {} });
    const groups: SegmentGroup[] = [{ type: 'tool-call-group', calls }];
    assert.equal(buildProcessingSummary(groups, undefined, false, true), '80 次工具调用（79 次已有结果）');
    assert.equal(buildProcessingSummary(groups, undefined, false, false), '80 tool calls (79 with results)');
    assert.equal(buildProcessingSummary(groups, 51_000, false, false), 'Total time 51s · 80 tool calls (79 with results)');

    calls.pop();
    assert.equal(buildProcessingSummary(groups, undefined, false, true), '79 次工具调用');
    assert.equal(buildProcessingSummary(groups, undefined, false, false), '79 tool calls');
  });

  it('counts empty and unstructured legacy text as recorded results', () => {
    const groups: SegmentGroup[] = [{
      type: 'tool-call-group',
      calls: [
        { tool: 'read_file', args: {}, result: '' },
        { tool: 'list_files', args: {}, result: 'Legacy tool output' },
        { tool: 'git_query', args: {}, durationMs: 400 },
      ],
    }];
    assert.equal(buildProcessingSummary(groups, undefined, false, false), '3 tool calls (2 with results)');
  });
});
