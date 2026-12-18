import assert from 'node:assert/strict';
import test from 'node:test';
import { createClassicCoreBridge } from './classic-core-bridge.mjs';

function makeBridge({ requestImpl, ...hooks } = {}) {
  const calls = [];
  const client = {
    isReady: () => true,
    request: async (method, params, options) => {
      calls.push({ method, params, options });
      return requestImpl ? requestImpl(method, params, options) : { ok: true };
    },
  };
  const broadcasted = [];
  const bridge = createClassicCoreBridge({
    getClient: () => client,
    broadcast: (channel, payload) => broadcasted.push({ channel, payload }),
    ...hooks,
  });
  return { bridge, calls, broadcasted };
}

test('settingsSyncMirror returns safe 3-field defaults before warm and updates passively on settings.changed', async () => {
  const settingsEvents = [];
  const workspaceEvents = [];
  const { bridge, calls } = makeBridge({
    onSettingsChanged: (event) => settingsEvents.push(event),
    onWorkspacesChanged: (event) => workspaceEvents.push(event),
    requestImpl: async (method) => {
      if (method === 'settings.get') {
        return {
          appearance: 'dark',
          locale: 'en-US',
          shortcuts: { sendMessage: 'mod-enter' },
          apiSecretShouldNotLeakToMirror: 'hidden',
          workspaces: [{ id: 'w1', path: '/tmp/w1', name: 'w1' }],
          activeWorkspace: '/tmp/w1',
        };
      }
      if (method === 'workspace.list') {
        return {
          workspaces: [{ id: 'w1', path: '/tmp/w1', name: 'w1' }],
          activeWorkspace: '/tmp/w1',
        };
      }
      return { ok: true };
    },
  });

  // Safe defaults before warming — strictly 3 fields, zero disk I/O.
  const before = bridge.getSettingsSyncMirror();
  assert.deepEqual(Object.keys(before).sort(), ['appearance', 'locale', 'shortcuts']);
  assert.equal(before.appearance, null);
  assert.equal(before.locale, 'zh-CN');
  assert.deepEqual(before.shortcuts, {});

  // Warm cache populates mirror with strictly 3 fields.
  await bridge.warmSettingsCache();
  const warmed = bridge.getSettingsSyncMirror();
  assert.deepEqual(Object.keys(warmed).sort(), ['appearance', 'locale', 'shortcuts']);
  assert.equal(warmed.appearance, 'dark');
  assert.equal(warmed.locale, 'en-US');
  assert.deepEqual(warmed.shortcuts, { sendMessage: 'mod-enter' });
  assert.equal('apiSecretShouldNotLeakToMirror' in warmed, false);
  assert.deepEqual(bridge.getCachedWorkspaces(), [{ id: 'w1', path: '/tmp/w1', name: 'w1' }]);
  assert.equal(bridge.getCachedActiveWorkspace(), '/tmp/w1');

  // Push notification from Rust updates mirror passively without re-calling settings.get.
  bridge.handleNotification('settings.changed', {
    mirror: { appearance: 'light', locale: 'zh-CN', shortcuts: { globalSearch: 'CommandOrControl+K' } },
    settings: { appearance: 'light', locale: 'zh-CN', shortcuts: { globalSearch: 'CommandOrControl+K' } },
  });
  const afterPush = bridge.getSettingsSyncMirror();
  assert.deepEqual(Object.keys(afterPush).sort(), ['appearance', 'locale', 'shortcuts']);
  assert.equal(afterPush.appearance, 'light');
  assert.equal(afterPush.locale, 'zh-CN');
  assert.deepEqual(afterPush.shortcuts, { globalSearch: 'CommandOrControl+K' });
  assert.equal(settingsEvents.length, 1);

  bridge.handleNotification('workspaces.changed', {
    workspaces: [{ id: 'w2', path: '/tmp/w2', name: 'w2' }],
    activeWorkspace: '/tmp/w2',
  });
  assert.deepEqual(bridge.getCachedWorkspaces(), [{ id: 'w2', path: '/tmp/w2', name: 'w2' }]);
  assert.equal(bridge.getCachedActiveWorkspace(), '/tmp/w2');
  assert.equal(workspaceEvents.length, 1);

  assert.ok(calls.some((c) => c.method === 'settings.get'));
});

test('Wave 2A RPC methods forward cleanly across all 5 domains (Settings, Workspace, ModelRouting, Skills+Qoder, InputPrediction)', async () => {
  const { bridge, calls } = makeBridge({
    requestImpl: async (method, params) => {
      if (method === 'settings.update') return { appearance: params?.appearance || 'system', locale: 'zh-CN', shortcuts: {} };
      if (method === 'workspace.search_files') return { files: ['README.md'] };
      if (method === 'model_routing.preview') return { routing: {}, providers: [], singleModel: true, resolutions: [] };
      if (method === 'classic.skills.qoder_taxonomies') return { categories: [{ id: 'dev', name: 'Dev' }] };
      if (method === 'classic.skills.upload_zip') return { ok: true, id: 'uploaded-skill' };
      if (method === 'input_prediction.status') return { ready: false, reason: 'model_unconfigured' };
      return { ok: true };
    },
  });

  await bridge.updateSettings({ appearance: 'dark' });
  await bridge.exportSettings('/tmp/export');
  await bridge.importSettings('/tmp/export');
  await bridge.getDeveloperSettings();
  await bridge.updateDeveloperSettings({ trace: true });
  await bridge.resetDeveloperSettings();
  await bridge.getDeveloperDiagnostics();
  await bridge.setLocale('en-US');
  await bridge.getBootstrap({ platform: 'darwin' });
  await bridge.getSession();
  await bridge.pendingTaskWrite({ prompt: 'hi' });
  await bridge.pendingTaskPeek();
  await bridge.pendingTaskConsume();
  await bridge.pendingTaskClear();

  await bridge.workspaceList();
  await bridge.workspaceEnsureDefault();
  await bridge.workspacePreviewDefault();
  await bridge.workspaceAdd('/tmp/a');
  await bridge.workspaceSetActive('/tmp/a');
  await bridge.workspaceUpdate('/tmp/a', { name: 'A' });
  await bridge.workspaceAddLinkedFolder('/tmp/a', '/tmp/b');
  await bridge.workspaceRemoveLinkedFolder('/tmp/a', '/tmp/b');
  await bridge.workspaceSetPrimary('/tmp/a', '/tmp/b');
  await bridge.workspaceInfo('/tmp/a');
  const searchRes = await bridge.workspaceSearchFiles({ workspacePath: '/tmp/a', query: 'README' });
  assert.deepEqual(searchRes, { files: ['README.md'] });
  await bridge.workspaceRemove('/tmp/a');
  await bridge.projectsList();

  await bridge.modelRoutingGet();
  await bridge.modelRoutingUpdate({ verifierPreferDifferentFamily: false });
  await bridge.modelRoutingPreview();

  await bridge.refreshSkills();
  await bridge.listSkillInstallTargets();
  await bridge.uploadSkillZip({ fileName: 'demo.zip', bytesBase64: 'UEs=' });
  await bridge.marketplaceList();
  await bridge.marketplaceGetDetail('a');
  await bridge.marketplaceInstall('a');
  await bridge.skillHubQuery({ query: 'docs' });
  await bridge.skillHubGetDetail({ namespace: 'ns', slug: 's' });
  await bridge.skillHubGetStatus();
  await bridge.skillHubSync();
  await bridge.skillHubInstall({ namespace: 'ns', slug: 's' });
  await bridge.skillHubListCategories();
  await bridge.qoderQuery({ query: 'git' });
  await bridge.qoderGetDetail({ id: 'q1' });
  await bridge.qoderInstall({ id: 'q1' });
  const qoderTax = await bridge.qoderListTaxonomies();
  assert.deepEqual(qoderTax, { categories: [{ id: 'dev', name: 'Dev' }] });

  await bridge.inputPredictionRequest({ draft: 'hello' });
  await bridge.inputPredictionCancel({ requestId: 'r1' });
  await bridge.inputPredictionValidate({ token: 'tok' });
  const predStatus = await bridge.inputPredictionStatus();
  assert.deepEqual(predStatus, { ready: false, reason: 'model_unconfigured' });

  const methods = calls.map((c) => c.method);
  for (const expected of [
    'settings.update',
    'settings.export',
    'settings.import',
    'developer_settings.get',
    'developer_settings.update',
    'developer_settings.reset',
    'developer_settings.diagnostics',
    'locale.set',
    'core.bootstrap',
    'session.get',
    'pending_task.write',
    'pending_task.peek',
    'pending_task.consume',
    'pending_task.clear',
    'workspace.list',
    'workspace.ensure_default',
    'workspace.preview_default',
    'workspace.add',
    'workspace.set_active',
    'workspace.update',
    'workspace.add_linked_folder',
    'workspace.remove_linked_folder',
    'workspace.set_primary',
    'workspace.info',
    'workspace.search_files',
    'workspace.remove',
    'projects.list',
    'model_routing.get',
    'model_routing.update',
    'model_routing.preview',
    'classic.skills.refresh',
    'classic.skills.install_targets',
    'classic.skills.upload_zip',
    'classic.skills.marketplace_list',
    'classic.skills.marketplace_detail',
    'classic.skills.marketplace_install',
    'classic.skills.skillhub_query',
    'classic.skills.skillhub_detail',
    'classic.skills.skillhub_status',
    'classic.skills.skillhub_sync',
    'classic.skills.skillhub_install',
    'classic.skills.skillhub_categories',
    'classic.skills.qoder_query',
    'classic.skills.qoder_detail',
    'classic.skills.qoder_install',
    'classic.skills.qoder_taxonomies',
    'input_prediction.request',
    'input_prediction.cancel',
    'input_prediction.validate',
    'input_prediction.status',
  ]) {
    assert.ok(methods.includes(expected), `missing forwarded RPC method: ${expected}`);
  }
});
