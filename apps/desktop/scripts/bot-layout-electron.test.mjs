import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installBotLayout() {
  localStorage.setItem('peer.projectAgent.botListWidth', new URLSearchParams(location.search).get('view'));
  const settings = { appearance: { mode: 'dark', windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const model = { id: 'm', label: 'GPT-5.4', available: true, groupId: 'openai', model: 'gpt-5.4', providerName: 'OpenAI' };
  const provider = { ...model, enabled: true, name: 'OpenAI', apiKeyConfigured: true, authMethod: 'api_key' };
  const profile = {
    workspaceId: 'dev', displayName: 'peer-dev', kind: 'project', agentConversationId: 'thread',
    avatar: { kind: 'generated', shape: 'star', color: 'teal', variant: 0, neck: 'none' },
    modelPolicy: { overrides: { project_agent: { mode: 'fixed', modelProviderId: model.id } } },
  };
  const item = { workspaceId: 'dev', profile, state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview: 'Ready', lastActiveAt: new Date().toISOString() };
  const subscribe = () => () => {};
  const unavailable = async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
  window.peerAgent = new Proxy({
    initialSettings: settings,
    getBootstrap: async () => ({
      availableLocales: ['zh-CN'], capabilities: [], projects: [], llmProviders: [provider],
      session: { sessionId: 'fixture', status: 'local_ready', accessLevel: 'full_access', locale: 'zh-CN' },
    }),
    getSettings: async () => settings,
    getShortcutStatus: async () => null,
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({ ok: true, items: [item] }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: false, pinned: false, revision: 'fixture' }),
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [], snapshots: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, groups: [], teams: [], revision: 1 }),
    projectAgentGet: async () => ({
      ok: true, profile, path: '/fixture/peer-dev', pathExists: true, modelOptions: [model],
      modelViews: { project_agent: { eligibleModelIds: ['m'], resolution: { ok: true, selection: { modelProviderId: 'm' } } } },
    }),
    projectAgentGitOverview: async () => ({ ok: true, mode: 'single', repos: [{ repoKey: '.', name: 'peer-dev', defaultRef: 'origin/main' }], defaultBases: {} }),
    projectAgentReadAccessPolicy: async () => ({ ok: true, policy: { workspaceId: 'dev', conversationId: 'thread', revision: 1, accessLevel: 'full_local' } }),
    projectAgentReadInputDraft: async () => ({ ok: true, snapshot: { revision: 0, draft: { text: '', attachments: [] }, pending: [] } }),
    projectAgentListObligationGrants: async () => ({ ok: true, grants: [] }),
    projectAgentListSessions: async () => ({ ok: true, sessions: [] }),
    projectAgentListApprovals: async () => ({ ok: true, directCards: [], approvals: [] }),
    projectAgentReadConversation: async () => ({
      ok: true, messages: [], nextCursor: null, cards: [], pendingInputs: [],
      threadRuntime: { runtimeState: 'locked', lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin' }, conversationId: 'thread' },
    }),
    llmListProviders: async () => [provider],
    botBus: { list: unavailable, onChange: subscribe },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      return String(key).startsWith('on') ? subscribe : unavailable;
    },
  });
}

function composerGeometry() {
  const rect = selector => document.querySelector(selector).getBoundingClientRect();
  const controls = ['.bot-attach-button', '.bot-access-picker button', 'button.bot-branch-trigger',
    '.unified-runtime-trigger', '.bot-composer-actions button[type=submit]'];
  const overlaps = [];
  for (const [i, name] of controls.entries()) {
    const a = rect(name);
    for (const other of controls.slice(i + 1)) {
      const b = rect(other);
      if (a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top) overlaps.push([name, other]);
    }
  }
  return {
    sidebar: rect('.bot-column').width, stage: rect('.bot-main-thread').width,
    label: rect('.unified-runtime-trigger .model-selection-trigger-label').width, overlaps,
    overflow: document.documentElement.scrollWidth - innerWidth,
  };
}

test('BotListShell preserves the reading stage, composer controls and drawer focus at narrow widths', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { app, page, open } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1040, height: 720, focusable: false, useContentSize: true });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const resize = async width => {
    await app.evaluate(({ BrowserWindow }, w) => BrowserWindow.getAllWindows()[0].setContentSize(w, 720), width);
    await page.waitForFunction(w => innerWidth === w, width);
  };
  const check = async () => {
    const geometry = await page.evaluate(composerGeometry);
    assert.deepEqual(geometry.overlaps, []);
    assert.ok(geometry.label >= 38);
    assert.equal(geometry.overflow, 0);
    return geometry;
  };
  for (const [width, sidebar] of [[1040, 240], [960, 240], [1040, 360], [960, 360]]) {
    await resize(width);
    await open(String(sidebar), 'dark');
    await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
    await page.locator('.unified-runtime-trigger .model-selection-trigger-label').waitFor();
    await page.locator('button.bot-branch-trigger').waitFor();
    await page.locator('.bot-access-picker button').waitFor();
    const before = await check();
    assert.equal(before.sidebar, sidebar);
    const identity = page.locator('.bot-main-identity').first();
    const panel = page.locator('[data-drawer-cover="true"] .bot-drawer-panel');
    for (const dismissal of ['Escape', 'outside']) {
      await identity.click();
      await panel.waitFor();
      await page.waitForFunction(() => document.activeElement.closest('.bot-drawer-panel'));
      assert.equal(await page.locator('[role="dialog"], [aria-modal="true"]').count(), 0);
      assert.equal((await check()).stage, before.stage);
      assert.ok(await panel.evaluate(node => node.getBoundingClientRect().bottom
        <= document.querySelector('.bot-composer').getBoundingClientRect().top));
      if (dismissal === 'Escape') await page.keyboard.press('Escape');
      else await page.mouse.click(sidebar === 240 ? 100 : sidebar + 50, 200);
      await panel.waitFor({ state: 'detached' });
      await page.waitForFunction(() => document.activeElement.matches('.bot-main-identity'));
    }
  }
  const chrome = await page.evaluate(() => innerWidth - document.querySelector('.bot-main-thread').getBoundingClientRect().width);
  for (const stage of [360, 380, 400, 420, 440]) {
    await resize(Math.round(stage + chrome));
    assert.equal((await check()).stage, stage);
  }
  await resize(1280);
  await page.locator('.bot-main-identity').first().evaluate(b => b.click());
  await page.locator('.bot-drawer-dock.is-open').waitFor();
  assert.ok((await check()).stage >= 460);
  assert.deepEqual(errors, []);
});
