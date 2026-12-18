import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { createConversationStore } from '../../../../../packages/conversation-store/src/index.mjs';
import { createGoalPlanStore } from '../host-runtime/goal-plan-store.mjs';
import { createFixtureProjectRegistry as createProjectRegistry } from '../../../scripts/fixture-project-registry.mjs';
import { registerDesktopProjectAgent } from './project-agent-host.mjs';

test('registerDesktopProjectAgent converges onto Rust Core without booting a dormant Node Bot runner', async t => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-desktop-host-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(path.join(dir, 'projects'), { recursive: true });
  const registry = createProjectRegistry({ filePath: path.join(dir, 'projects', 'registry.json') });
  const { workspaceId } = registry.ensureForPath(dir);

  const coreCalls = [];
  let readyHost = null;
  const handlers = new Map();
  const sender = {}, owner = {}, report = { schemaVersion: 1, bots: [] };
  let diagnostics = { ok: true, report };
  const registrations = registerDesktopProjectAgent({
    dataHome: dir,
    enabled: () => true,
    getSettings: () => ({}),
    holdsLease: () => false,
    conversationStore: createConversationStore({ storeDir: path.join(dir, 'conversations') }),
    goalPlanStore: createGoalPlanStore({ storeDir: path.join(dir, 'goal-plans') }),
    BrowserWindow: { fromWebContents: contents => contents === sender ? owner : null },
    dialog: { showSaveDialog: async (parent, options) => {
      assert.equal(parent, owner);
      assert.equal(options.defaultPath, 'peer-agent-diagnostics.json');
      return { canceled: true };
    } },
    classicCoreBridge: {
      projectBotDiagnostics: async () => diagnostics,
      isAvailable: () => true,
      isProjectBotHostActive: () => true,
      projectBotList: async () => {
        coreCalls.push('list');
        return { ok: true, items: [{ workspaceId, state: {} }] };
      },
      projectBotGet: async (params) => {
        coreCalls.push(['get', params.workspaceId]);
        return { ok: true, item: { workspaceId, profile: {} }, path: dir, pathExists: true };
      },
      readProjectBotAgentStatus: () => 'idle',
    },
    onReady: host => { readyHost = host; },
  });
  t.after(() => readyHost?.dispose?.());

  for (const reg of registrations) {
    reg.register({ handle: (channel, fn) => handlers.set(channel, fn) });
  }
  assert.ok(handlers.has('project-agent:list'));
  assert.ok(handlers.has('project-agent:get'));
  assert.ok(handlers.has('project-objectives:list'));
  assert.ok(handlers.has('project-memory:list'));

  const diagnose = payload => handlers.get('project-agent:diagnostics')({ sender }, payload);
  assert.deepEqual(await diagnose({ action: 'read' }), { ok: true, report });
  assert.deepEqual(await diagnose({ action: 'export', filePath: '/untrusted' }), { ok: false, code: 'INVALID_INPUT' });
  assert.deepEqual(await diagnose({ action: 'export' }), { ok: true, saved: false, cancelled: true, report });
  diagnostics = { ok: false };
  assert.deepEqual(await diagnose({ action: 'read' }), { ok: false, code: 'DIAGNOSTICS_UNAVAILABLE' });

  const listResult = await handlers.get('project-agent:list')({}, {});
  assert.equal(listResult.ok, true);
  assert.equal(listResult.items.length, 1);
  assert.equal(listResult.items[0].state.agentStatus, 'idle');

  const getResult = await handlers.get('project-agent:get')({}, { workspaceId });
  assert.equal(getResult.ok, true);
  assert.equal(getResult.pathExists, true);
  assert.deepEqual(coreCalls, ['list', ['get', workspaceId]]);
});
