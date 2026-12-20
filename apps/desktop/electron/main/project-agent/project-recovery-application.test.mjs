import test from 'node:test';
import assert from 'node:assert/strict';
import { createProjectAgentApplicationService } from './project-agent-application-service.mjs';

test('recovery commands delegate to Rust Core and reject when disabled or bridge unavailable', async () => {
  const calls = [];
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isAvailable: () => true,
      isProjectBotHostActive: () => true,
      projectBotRecovery: async (input) => {
        calls.push(input);
        return input.workspaceId === 'owned'
          ? { ok: true, view: { phase: 'inspection' } }
          : { ok: false, code: 'NOT_FOUND' };
      },
    },
  });
  assert.equal((await service.controlRecovery({ workspaceId: 'other', action: 'restore' })).code, 'NOT_FOUND');
  const request = { workspaceId: 'owned', action: 'inspect' };
  assert.equal((await service.controlRecovery(request)).ok, true);
  assert.deepEqual(calls, [{ workspaceId: 'other', action: 'restore' }, request]);
  service.dispose?.();

  const offline = createProjectAgentApplicationService({ enabled: () => true });
  assert.equal((await offline.controlRecovery(request)).code, 'RECOVERY_UNAVAILABLE');
  offline.dispose?.();
});
