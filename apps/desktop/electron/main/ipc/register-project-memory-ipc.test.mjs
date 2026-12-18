import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { createBotProfileStore } from '../host-runtime/project-agent/bot-profile-store.mjs';

import { createProjectMemoryService } from '../project-agent/project-memory-service.mjs';
import { createProjectMemoryIpcRegistrations } from './register-project-memory-ipc.mjs';

function harness(ports) {
  const handlers = new Map();
  const [registration] = createProjectMemoryIpcRegistrations({ memory: ports });
  assert.equal(registration.owner, 'project-memory-ipc');
  registration.register({ handle: (channel, handler) => handlers.set(channel, handler) });
  assert.deepEqual([...handlers.keys()], [
    'project-memory:list', 'project-memory:policy', 'project-memory:pin',
    'project-memory:forget', 'project-memory:purge', 'project-memory:consolidate', 'project-memory:restore', 'project-memory:edit',
    'project-memory:export', 'project-memory:candidates-list', 'project-memory:candidates-resolve', 'project-memory:propose-undo', 'project-memory:propose-rescope', 'project-memory:learned-receipt', 'project-memory:set-switches',
  ]);
  return (action, args) => handlers.get(`project-memory:${action}`)({}, args);
}

const workspaceId = 'ws-1';
const enabled = { workspaceId, useMemory: true, policyEpoch: 3, rootStatus: { status: 'legacy', readOnly: false } };
const disabled = { ...enabled, useMemory: false, policyEpoch: 4, reasonCodes: ['global_memory_disabled'] };

test('every memory IPC invokes the matching Native Core port', async () => {
  const calls = [];
  const changed = [];
  const pass = name => async params => {
    calls.push([name, params]);
    return { ok: true, item: { id: 'one' } };
  };
  const patch = { workspaceId, patch: { globalEnabled: false, projectEnabled: false },
    expected: { settingsRevision: 'current-settings', profileRevision: 'outdated-profile' } };
  const partial = {
    ok: false, settingsCommit: 'applied', profileCommit: 'conflict', effective: disabled,
    settingsRevision: 'next-settings', profileRevision: 'actual-profile', policyEpoch: 4,
  };
  const run = harness(createProjectMemoryService({
    classicCoreBridge: {
      isAvailable: () => true,
      projectMemoryPolicy: async () => ({ ok: true, policy: disabled }),
      projectMemoryList: async () => ({ ok: true, policy: disabled, items: [] }),
      projectMemoryPin: pass('pin'),
      projectMemoryForget: pass('forget'),
      projectMemoryPurge: pass('purge'),
      projectMemoryConsolidate: pass('consolidate'),
      projectMemoryRestore: pass('restore'),
      projectMemoryEdit: pass('edit'),
      projectMemorySetSwitches: async args => {
        assert.deepEqual(args, patch);
        return partial;
      },
    },
    onChanged: id => changed.push(id),
  }));
  assert.deepEqual((await run('policy', { workspaceId })).policy, disabled);
  assert.deepEqual((await run('list', { workspaceId })).items, []);
  for (const action of ['pin', 'forget', 'purge', 'consolidate', 'restore', 'edit']) {
    assert.equal((await run(action, { workspaceId, id: 'one' })).ok, true);
  }
  assert.deepEqual(calls.map(([action]) => action), ['pin', 'forget', 'purge', 'consolidate', 'restore', 'edit']);
  assert.deepEqual(changed, Array(6).fill(workspaceId));
  assert.deepEqual(await run('set-switches', patch), partial);
});

test('memory IPC fails closed when the native owner is unavailable', async () => {
  const run = harness(createProjectMemoryService());
  for (const action of ['policy', 'list', 'pin', 'forget', 'purge', 'consolidate', 'restore', 'edit', 'set-switches']) {
    assert.deepEqual(await run(action, { workspaceId }), { ok: false, code: 'MEMORY_POLICY_UNAVAILABLE' });
  }
});

test('export rereads native admission after the user chooses the destination', async t => {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'adr140-memory-export-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const filePath = path.join(directory, 'archive.json');
  let policy = enabled;
  const bridge = {
    isAvailable: () => true,
    projectMemoryList: async () => ({
      ok: true, policy, items: policy.useMemory ? [{ id: 'one', text: 'Native item' }] : [],
    }),
    projectMemoryExport: async ({ targetPath }) => {
      if (!policy.useMemory) return { ok: false, code: 'memory_disabled' };
      const content = JSON.stringify({ items: [{ id: 'one', text: 'Native item' }] });
      if (targetPath) writeFileSync(targetPath, content, 'utf8');
      return { ok: true, count: 1, content, path: targetPath ?? null };
    },
  };
  const closed = createProjectMemoryService({ classicCoreBridge: bridge,
    showSaveDialog: async () => { policy = disabled; return { filePath }; },
  });
  assert.deepEqual(await closed.exportMemory({ workspaceId, format: 'json' }), { ok: false, code: 'memory_disabled' });
  assert.equal(existsSync(filePath), false);
  policy = enabled;
  const open = createProjectMemoryService({ classicCoreBridge: bridge, showSaveDialog: async () => ({ filePath }) });
  assert.equal((await open.exportMemory({ workspaceId, format: 'json' })).ok, true);
  assert.match(readFileSync(filePath, 'utf8'), /Native item/);
});

test('a legacy profile edit preserves the committed native memory switch', t => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'adr140-memory-profile-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const profiles = createBotProfileStore({ rootDir: root });
  const created = profiles.create({ workspaceId, displayName: 'Before', agentConversationId: 'conv-1' });
  assert.equal(created.ok, true);
  const file = path.join(root, 'projects', workspaceId, 'profile.json');
  writeFileSync(file, JSON.stringify({ ...created.profile, memoryEnabled: false }));
  assert.equal(profiles.save({ ...created.profile, displayName: 'After', memoryEnabled: true }).ok, true);
  assert.equal(profiles.read(workspaceId).displayName, 'After');
  assert.equal(profiles.read(workspaceId).memoryEnabled, false);

  const malformed = JSON.stringify({ ...created.profile, memoryEnabled: null });
  writeFileSync(file, malformed);
  assert.throws(() => profiles.save({ ...created.profile, displayName: 'Renamed' }), /invalid_memory_profile/);
  assert.equal(readFileSync(file, 'utf8'), malformed);
});
