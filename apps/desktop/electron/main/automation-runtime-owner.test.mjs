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
