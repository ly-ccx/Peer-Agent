import assert from 'node:assert/strict';
import test from 'node:test';
import {
  invalidateRecentMetadata,
  mapLimited,
  readRecentMetadata,
  retainRecentMetadataWorkspace,
  writeRecentMetadata,
} from './recentResourceMetadata.ts';

test('recent metadata stays in memory for 30 seconds and drops other workspaces', () => {
  invalidateRecentMetadata('ws-a');
  invalidateRecentMetadata('ws-b');
  writeRecentMetadata('ws-a', 'guide', { ok: true, resolvedPath: '/tmp/guide.md' }, 1_000);
  writeRecentMetadata('ws-b', 'other', { ok: false }, 1_000);
  assert.deepEqual(readRecentMetadata('ws-a', 'guide', 1_000 + 29_000), { ok: true, resolvedPath: '/tmp/guide.md', at: 1_000 });
  assert.equal(readRecentMetadata('ws-a', 'guide', 1_000 + 30_001), null);
  writeRecentMetadata('ws-a', 'guide', { ok: true, resolvedPath: '/tmp/guide.md' }, 2_000);
  retainRecentMetadataWorkspace('ws-a');
  assert.equal(readRecentMetadata('ws-b', 'other', 2_000), null);
  assert.equal(readRecentMetadata('ws-a', 'guide', 2_000)?.resolvedPath, '/tmp/guide.md');
  invalidateRecentMetadata('ws-a', 'guide');
  assert.equal(readRecentMetadata('ws-a', 'guide', 2_000), null);
});

test('metadata probes run at most four at a time and return one batch', async () => {
  let active = 0;
  let peak = 0;
  const rows = await mapLimited([0, 1, 2, 3, 4, 5], 4, async (item) => {
    active += 1;
    peak = Math.max(peak, active);
    await new Promise((resolve) => setTimeout(resolve, 5));
    active -= 1;
    return item * 2;
  });
  assert.deepEqual(rows, [0, 2, 4, 6, 8, 10]);
  assert.equal(peak, 4);
});
