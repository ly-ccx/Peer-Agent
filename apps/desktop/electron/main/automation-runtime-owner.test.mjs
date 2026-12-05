import assert from 'node:assert/strict';
import test from 'node:test';
import { createAutomationRuntimeOwner } from './automation-runtime-owner.mjs';

function harness() {
  const requests = [];
  const owner = createAutomationRuntimeOwner({
    legacyStore: {
      getDefinition: () => null,
      listRuns: () => [],
      getRun: () => null,
    },
    request: async (method, params) => {
      requests.push([method, params]);
      if (method === 'routine.list') return { items: [
        { id: 'legacy', revision: 1, name: 'Legacy task', enabled: false, sourceKind: 'legacy_automation',
          diagnostic: 'LEGACY_WRITER_CUTOVER_REQUIRED' },
        { id: 'watch', sourceKind: 'project_watch' },
      ] };
      if (method === 'routine.run_now') return { ok: true, runId: 'run', status: 'queued' };
      return { ok: true };
    },
  });
  return { owner, requests };
}

test('development startup leaves legacy cutover pending and reads the daemon projection', async () => {
  const { owner, requests } = harness();
  await owner.start();
  const rows = await owner.applicationService.list();
  assert.equal(rows.length, 1);
  assert.equal(rows[0].definition.status, 'paused');
  assert.equal(rows[0].definition.diagnostic, 'LEGACY_WRITER_CUTOVER_REQUIRED');
  owner.dispose();
  assert.deepEqual(requests, [['routine.list', { cursor: undefined }]]);
});

test('packaged startup attests cutover and manual commands go to the daemon', async () => {
  const { owner, requests } = harness();
  await owner.start({ ownsPackagedInstance: true });
  assert.deepEqual(requests[0], ['routine.cutover_legacy', { confirmed: true, mode: 'desktop_single_instance' }]);
  const receipt = await owner.applicationService.runNow({ automationId: 'legacy' });
  assert.equal(receipt.runId, 'run');
  assert.equal(requests[2][0], 'routine.run_now');
  assert.equal(requests[2][1].routineId, 'legacy');
  assert.match(requests[2][1].operationId, /^[a-f0-9-]{36}$/);
});

test('legacy attention and history use the Rust status while retaining original facts', async () => {
  const previous = {
    runId: 'old-run',
    snapshot: { name: 'Original name', schedule: { kind: 'manual' } },
    receipt: { summary: 'Original summary', evidenceRefs: ['local-evidence'] },
  };
  const owner = createAutomationRuntimeOwner({
    legacyStore: { getDefinition: () => null, getRun: () => previous, listRuns: () => [] },
    request: async () => ({ globallyPaused: true, items: [{
      id: 'legacy',
      revision: 2,
      name: 'Current name',
      enabled: true,
      sourceKind: 'legacy_automation',
      activeRun: { id: 'old-run', routineId: 'legacy', status: 'waiting_permission' },
      latestRun: { id: 'old-run', routineId: 'legacy', status: 'waiting_permission', scheduledFor: '2026-10-10T08:00:00Z' },
      legacyDefinition: { notifications: { needsAttention: 'badge_only' } },
    }] }),
  });
  const [item] = await owner.applicationService.list();
  assert.equal(item.activeRun.runId, 'old-run');
  assert.equal(item.needsAttention, true);
  assert.deepEqual(item.latestRun.receipt, previous.receipt);
  assert.deepEqual(item.latestRun.snapshot, previous.snapshot);
  assert.equal(item.definition.notifications.needsAttention, 'badge_only');
  const runtime = await owner.runtimeState();
  assert.equal(runtime.globallyPaused, true);
  assert.deepEqual(runtime.activeRunIds, ['old-run']);
});

const emptyLegacy = { getDefinition: () => null, getRun: () => null };
const runRow = (id, status) => ({ id, routineId: 'R', status, definitionRevision: 1, scheduledFor: '2026-12-01T00:00:00Z' });
const directoryRow = (revision) => ({
  id: 'R', revision, sourceKind: 'legacy_automation', name: 'review', enabled: true,
  legacyDefinition: { name: 'review', prompt: 'updated prompt' },
});

test('exact history reads use the primary key and preserve frozen or unavailable fields', async () => {
  let run = runRow('first', 'succeeded');
  const owner = createAutomationRuntimeOwner({
    legacyStore: emptyLegacy,
    request: async (method, params) => {
      assert.equal(method, 'routine.get_run');
      assert.deepEqual(params, { runId: 'first' });
      return { item: run };
    },
  });
  assert.deepEqual((await owner.applicationService.getRun({ runId: 'first' })).snapshot,
    { definitionVersion: 1, unavailable: true });
  run = { ...run, snapshot: { definitionVersion: 1, name: 'original', prompt: 'old prompt' } };
  assert.deepEqual((await owner.applicationService.getRun({ runId: 'first' })).snapshot, run.snapshot);
});

test('old Core history lookup follows cursors through the 101st run', async () => {
  const history = Array.from({ length: 101 }, (_, i) => runRow('r' + (101 - i), 'succeeded'));
  const cursors = [];
  const owner = createAutomationRuntimeOwner({
    legacyStore: emptyLegacy,
    request: async (method, { cursor }) => {
      if (method === 'routine.get_run') throw Object.assign(new Error('Method not found'), { code: -32601 });
      if (method === 'routine.list') return { items: [directoryRow(2)] };
      assert.equal(method, 'routine.runs');
      cursors.push(cursor);
      return cursor ? { items: history.slice(100) } : { items: history.slice(0, 100), nextCursor: 'next' };
    },
  });
  const run = await owner.applicationService.getRun({ runId: 'r1' });
  assert.equal(run.runId, 'r1');
  assert.equal(run.snapshot.prompt, undefined);
  assert.deepEqual(cursors, [undefined, 'next']);
});

test('newer skipped and unreserved queued rows never determine active membership', async () => {
  const row = directoryRow(2);
  row.latestRun = runRow('newer', 'skipped');
  row.activeRun = runRow('older', 'running');
  const owner = createAutomationRuntimeOwner({ legacyStore: emptyLegacy, request: async () => ({ items: [row] }) });
  const [item] = await owner.applicationService.list();
  assert.equal(item.latestRun.runId, 'newer');
  assert.equal(item.activeRun.runId, 'older');
  assert.deepEqual((await owner.runtimeState()).activeRunIds, ['older']);
  delete row.activeRun;
  row.latestRun = runRow('deferred', 'queued');
  assert.deepEqual((await owner.runtimeState()).activeRunIds, []);
});

test('late directory page cannot roll back the rows or pause flag', async () => {
  const pending = Promise.withResolvers();
  let calls = 0;
  const owner = createAutomationRuntimeOwner({
    legacyStore: emptyLegacy,
    request: async () => ++calls === 1 ? pending.promise : { items: [directoryRow(2)], globallyPaused: true },
  });
  const old = owner.runtimeState();
  assert.equal((await owner.applicationService.get({ automationId: 'R' })).version, 2);
  pending.resolve({ items: [directoryRow(1)], globallyPaused: false });
  assert.equal((await old).globallyPaused, true);
  assert.equal(owner.overview.listDefinitions()[0].version, 2);
});

test('classic Core bridge admits exact Routine history reads through the desktop owner', async () => {
  const { createClassicCoreBridge } = await import('./classic-core-bridge.mjs');
  const client = {
    isReady: () => true,
    request: async (method, params) => {
      assert.equal(method, 'routine.get_run');
      assert.deepEqual(params, { runId: 'r1' });
      return { ok: true, item: runRow('r1', 'succeeded') };
    },
  };
  const bridge = createClassicCoreBridge({ getClient: () => client });
  const owner = createAutomationRuntimeOwner({ legacyStore: emptyLegacy, request: bridge.persistentWorkspaceRequest });
  assert.equal((await owner.applicationService.getRun({ runId: 'r1' })).runId, 'r1');
});
