import assert from 'node:assert/strict';
import test from 'node:test';
import type { UnifiedUsageQuery, UnifiedUsageSnapshot } from '@peer-agent/protocol';
import { readSettledUsageSnapshot, usageRefreshQuery } from './usageRefresh.ts';

function snapshot(refreshInProgress: boolean): UnifiedUsageSnapshot {
  const empty = { status: 'unavailable' as const, freshness: 'unavailable' as const };
  return {
    schemaVersion: 1,
    observedAt: '2026-12-09T00:00:00.000Z',
    account: null,
    refreshInProgress,
    l1: empty,
    l2: [],
    interruptions: [],
    l3: { status: 'observed', freshness: refreshInProgress ? 'stale' : 'fresh', windows: [] },
    l4: empty,
  };
}

test('a provider refresh follows an in-progress snapshot and skips local runtime probes', async () => {
  const params: UnifiedUsageQuery = {
    filters: { groupId: 'glm' },
    refreshSubscription: true,
    refreshVendor: true,
  };
  const seen: UnifiedUsageQuery[] = [];
  const published: Array<{ settled: boolean; refreshInProgress?: boolean; freshness?: string }> = [];
  let calls = 0;
  await readSettledUsageSnapshot(async query => {
    seen.push(query);
    calls += 1;
    return calls === 1 ? snapshot(true) : snapshot(false);
  }, params, true, {
    isCurrent: () => true,
    wait: async () => {},
    publish: (value, settled) => published.push({
      settled,
      refreshInProgress: value.refreshInProgress,
      freshness: value.l3.freshness,
    }),
  });
  assert.equal(seen[0]?.refreshRuntime, false);
  assert.equal(seen[0]?.forceRefresh, true);
  assert.equal(seen[0]?.refreshSubscription, true);
  assert.equal(seen[0]?.refreshVendor, true);
  assert.equal(seen[1]?.forceRefresh, false);
  assert.equal(seen[1]?.refreshRuntime, undefined);
  assert.equal(seen[1]?.filters?.groupId, 'glm');
  assert.deepEqual(published, [
    { settled: false, refreshInProgress: true, freshness: 'stale' },
    { settled: true, refreshInProgress: false, freshness: 'fresh' },
  ]);
});

test('a global refresh may probe local runtimes, and an explicit provider probe is kept', () => {
  const global = usageRefreshQuery({ refreshVendor: true }, true);
  assert.equal(global.refreshRuntime, true);
  assert.equal(global.forceRefresh, true);
  assert.equal(global.refreshSubscription, true);
  const explicit = usageRefreshQuery({ filters: { groupId: 'glm' }, refreshRuntime: true }, true);
  assert.equal(explicit.refreshRuntime, true);
  const quiet = usageRefreshQuery({ filters: { groupId: 'glm' }, refreshRuntime: false }, true);
  assert.equal(quiet.refreshRuntime, false);
});

test('a replaced ticket stops the follow-up read', async () => {
  let current = true;
  let reads = 0;
  let published = 0;
  await readSettledUsageSnapshot(async () => {
    reads += 1;
    return snapshot(true);
  }, { filters: { groupId: 'opencode' } }, false, {
    isCurrent: () => current,
    wait: async () => { current = false; },
    publish: () => { published += 1; },
  });
  assert.equal(reads, 1);
  assert.equal(published, 1);
});

test('polling stops at the safety cap and then clears loading', async () => {
  let reads = 0;
  const settled: boolean[] = [];
  await readSettledUsageSnapshot(async () => {
    reads += 1;
    return snapshot(true);
  }, {}, false, {
    isCurrent: () => true,
    wait: async () => {},
    publish: (_value, done) => { settled.push(done); },
    pollLimit: 2,
  });
  assert.equal(reads, 3);
  assert.deepEqual(settled, [false, false, false, true]);
});

test('local usage log registry includes antigravity alongside codex and claude_code', async () => {
  const { readFileSync } = await import('node:fs');
  const unified = readFileSync(new URL('./unifiedUsage.ts', import.meta.url), 'utf8');
  assert.match(unified, /LOCAL_USAGE_LOGS\s*=\s*\['codex',\s*'claude_code',\s*'antigravity'\]/);
  const panel = readFileSync(new URL('./UsageStatsPanel.tsx', import.meta.url), 'utf8');
  assert.match(panel, /antigravity:\s*'Antigravity'/);
  const attribution = readFileSync(new URL('./UsageAttribution.tsx', import.meta.url), 'utf8');
  assert.match(attribution, /usageEngines\s*=\s*\['peer',\s*'codex',\s*'claude_code',\s*'antigravity',\s*'acp'\]/);
});
