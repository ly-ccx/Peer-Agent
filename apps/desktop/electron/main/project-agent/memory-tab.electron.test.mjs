import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest, electronTestWindowPath } from '../../../scripts/electron-test-launch.mjs';
import { build } from 'vite';

const desktop = fileURLToPath(new URL('../../../', import.meta.url));
const require = createRequire(import.meta.url);
const bridge = `
  const listeners = new Set();
  const pending = [];
  let reads = 0;
  let candidates = [{ id: "pref-1", revision: 3, text: "Use short examples" }];
  let hasConflict = true;
  window.purgeCalls=[];
  window.switchCalls=[];
  window.peerAgent = {
    projectMemoryList({ workspaceId, status }) {
      if (workspaceId !== 'fixture-bot') throw Error('unexpected memory scope');
      if (status === 'conflicted') return Promise.resolve({
        ok: true, items: hasConflict ? [{ id: 'conflict', status: 'conflicted' }] : [],
        policy: { useMemory: true },
      });
      reads++;
      return new Promise((resolve, reject) => pending.push({ resolve, reject }));
    },
    async projectMemoryPurge(args) { window.purgeCalls.push(args); return {ok: true}; },
    async projectMemorySetSwitches(args) { window.switchCalls.push(args); return {ok: false}; },
    async projectMemoryCandidatesList() { return { ok: true, pendingCount: candidates.length, candidates }; },
    async projectMemoryCandidatesResolve(args) {
      if (args.workspaceId !== 'fixture-bot' || args.id !== 'pref-1' || args.revision !== 3 || args.choice !== 'ignore') throw Error('unexpected candidate resolution');
      candidates = [];
      return { ok: true };
    },
    onProjectAgentChanged(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  window.memoryFixture = {
    state: () => ({ reads, listeners: listeners.size }),
    resolveConflict: () => { hasConflict = false; listeners.forEach(listener => listener({ workspaceIds: ['fixture-bot'] })); },
    emit: () => listeners.forEach(listener => listener({ workspaceIds: ['fixture-bot'] })),
    complete(kind, text) {
      const request = pending.shift();
      if (!request) throw Error('missing memory request');
      if (kind === 'error') return request.reject(Error('fixture read failed'));
      if (kind === 'unavailable') return request.resolve({ ok: false, code: 'memory_policy_unavailable' });
      request.resolve({ ok: true, items: [{ id: 'brief', kind: 'responsibility', scope: 'project', revision: 'a'.repeat(64), text }], policy: {
        useMemory: kind !== 'disabled', rootStatus: { readOnly: kind === 'readOnly' }, reasonCodes: [],
        autoCurate: true, globalEnabled: kind !== 'disabled', projectEnabled: true, policyEpoch: 1,
      } });
    },
  };
`;
const renderer = `
  import React, { useRef, useState } from 'react';
  import { createRoot } from 'react-dom/client';
  import { createI18n } from '@peer-agent/i18n';
  import { BotProfileDrawer } from './renderer/src/project-agent/drawer/BotProfileDrawer.tsx';
  import './renderer/src/styles.css';

  const i18n = createI18n('en');
  const workspaceId = 'fixture-bot';
  const noop = () => {};
  function Fixture() {
    const [memory, setMemory] = useState({ tab: 'general', open: true, sessionId: null });
    const triggerRef = useRef(null);
    return React.createElement(BotProfileDrawer, { workspaceId, i18n, isZh: false,
      profile: { workspaceId, displayName: 'Fixture Bot', avatar: { kind: 'generated', color: '#6474e5' } }, memory, onMemory: setMemory,
      modelControls: { views: {}, models: [] }, capabilities: { mountedSkillCount: 0, mountedMcpCount: 0 },
      sessions: [], sessionsAvailable: true, onRefreshSessions: async () => {}, triggerRef,
      onRestoreInspect: noop, onCloseInspect: noop, onProfile: noop, onDeleted: noop,
      taskContext: null, onTaskConversation: noop, locateSessionId: null });
  }
  createRoot(document.getElementById('root')).render(React.createElement(Fixture));
`;

test('the selected Bot drawer tab owns its memory reads and displays only confirmed data', { timeout: 60_000 }, async t => {
  const root = mkdtempSync(path.join(tmpdir(), 'peer-memory-tab-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const entry = '\0peer-memory-tab-fixture.tsx';
  await build({ root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-memory-tab-fixture', enforce: 'pre',
      resolveId(id, importer) {
        if (id === entry) return entry;
        if (importer === entry && id.startsWith('./')) return path.resolve(desktop, id);
      },
      load(id) { if (id === entry) return renderer; },
    }],
    build: { outDir: root, emptyOutDir: true, cssCodeSplit: false, rollupOptions: { input: entry,
      output: { entryFileNames: 'fixture.js', assetFileNames: '[name][extname]', format: 'iife', inlineDynamicImports: true } } },
  });
  const html = path.join(root, 'index.html');
  writeFileSync(html, `<!doctype html><html><meta charset="utf-8"><link rel="stylesheet" href="./style.css"><div id="root"></div><script>${bridge}</script><script src="./fixture.js"></script></html>`);
  const main = path.join(root, 'main.cjs');
  writeFileSync(main, `const {app,BrowserWindow}=require('electron');const {setupElectronFixtureWindows}=require(${JSON.stringify(electronTestWindowPath)});
    const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
    app.setPath('userData', ${JSON.stringify(path.join(root, 'user-data'))});
    app.whenReady().then(() => createWindow({ width: 920, height: 780, show: process.platform === 'linux',
      webPreferences: { backgroundThrottling: false } }).loadURL('about:blank'));`);
  const app = await launchElectronTest({ executablePath: process.env.PEER_TEST_ELECTRON ?? require('electron'), args: [main] });
  try {
    const page = await app.firstWindow();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route(/^https?:/, route => route.abort());
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.goto(pathToFileURL(html).href);
    const complete = (kind, text = 'Saved responsibility') => page.evaluate(([status, value]) => window.memoryFixture.complete(status, value), [kind, text]);
    const emit = () => page.evaluate(() => window.memoryFixture.emit());
    const saved = page.getByText('Saved responsibility', { exact: true });
    const empty = page.locator('.bot-memory-filter-empty');
    const memoryList = page.locator('.bot-memory-list');
    async function expectReadCount(reads) {
      await page.waitForFunction(expected => window.memoryFixture?.state().reads >= expected, reads, { timeout: 5000 })
        .catch(error => { throw new Error(`Expected ${reads} memory reads. Renderer errors: ${errors.join('\n')}`, { cause: error }); });
      assert.deepEqual(await page.evaluate(() => window.memoryFixture.state()), { reads, listeners: reads === 1 || reads === 8 ? 1 : 2 });
    }

    await expectReadCount(1);
    await complete('ok');
    await saved.waitFor();
    const memoryTab = page.getByRole('tab', { name: 'Memory', exact: true });
    await memoryTab.locator('.bot-drawer-tab-notice').waitFor();
    await memoryTab.click();
    await expectReadCount(2);
    await complete('ok');
    await saved.waitFor();
    const pending = page.getByText('Use short examples', { exact: true });
    await pending.waitFor();
    await page.getByText('1 active · 1 pending · 0 conflicts', {exact: true}).waitFor();
    const purge = page.getByRole('button', {name: 'Delete permanently', exact: true});
    await purge.waitFor();
    const shots = process.env.PEER_MEMORY_EVAL_SHOTS;
    if (shots) {
      mkdirSync(shots, { recursive: true });
      for (const theme of ['light', 'dark']) {
        await page.evaluate(value => document.documentElement.dataset.theme = value, theme);
        await page.screenshot({ path: path.join(shots, 'memory-tab-p2-' + theme + '.png') });
      }
    }
    await purge.click();
    await page.getByText('Permanently delete this memory and its managed copies? This cannot be undone.').waitFor();
    assert.equal(await page.evaluate(() => window.purgeCalls.length), 0);
    await page.getByRole('button', {name: 'Cancel', exact: true}).click();
    assert.equal(await page.evaluate(() => window.purgeCalls.length), 0);

    await page.getByRole('button', { name: 'Ignore for 30 days' }).click();
    await expectReadCount(3);
    assert.equal(await saved.isVisible(), true, 'the previous list remains visible while revalidating');
    await complete('ok');
    await pending.waitFor({state: 'detached'});

    await page.getByRole('button', { name: 'Status', exact: true }).click();
    await page.getByRole('option', { name: 'Revoked', exact: true }).click();
    await empty.waitFor();
    await emit();
    await expectReadCount(4);
    assert.equal(await empty.isVisible(), true, 'zero matching rows remains visible while revalidating');
    await complete('disabled', 'Policy-protected content');
    await memoryList.waitFor({ state: 'detached' });
    assert.equal(await empty.count(), 0);
    assert.equal(await page.getByText('Policy-protected content', { exact: true }).count(), 0);

    await emit();
    await expectReadCount(5);
    await complete('ok');
    await empty.waitFor();
    const controls = page.locator('.bot-memory-controls');
    if (await controls.getAttribute('open') === null) await controls.locator('summary').click();
    const globalSwitch = controls.getByRole('switch').first();
    await globalSwitch.focus();
    await emit();
    await expectReadCount(6);
    await complete('unavailable');
    await memoryList.waitFor({ state: 'detached' });
    await page.locator('.ui-form-feedback[role="alert"]').waitFor();
    assert.equal(await globalSwitch.count(), 1, 'the global switch stays mounted during the failed refresh');
    assert.equal(await globalSwitch.evaluate(node => node === document.activeElement), true);
    assert.equal(await globalSwitch.getAttribute('aria-disabled'), 'true');
    await page.keyboard.press('Space');
    assert.deepEqual(await page.evaluate(() => window.switchCalls), []);
    await emit();
    await expectReadCount(7);
    assert.equal(await memoryList.count(), 0, 'failed data must stay hidden while retrying');
    await complete('readOnly', 'Read-only content');
    await page.waitForFunction(() => document.activeElement?.getAttribute('aria-disabled') === 'false');
    assert.equal(await page.getByText('Read-only content', { exact: true }).count(), 0);

    await page.getByRole('tab', { name: 'General', exact: true }).click();
    await expectReadCount(8);
    assert.equal(await saved.count(), 0);
    await complete('ok', 'Fresh responsibility');
    await page.getByText('Fresh responsibility', { exact: true }).waitFor();
    await page.evaluate(() => window.memoryFixture.resolveConflict());
    await memoryTab.locator('.bot-drawer-tab-notice').waitFor({ state: 'detached' });
    await page.waitForFunction(() => window.memoryFixture.state().reads === 9);
    await complete('ok');
    await memoryTab.click();
    await expectReadCount(10);
    await complete('ok');
    await purge.click();
    await page.getByRole('button', {name: 'Confirm permanent deletion'}).click();
    await expectReadCount(11);
    assert.deepEqual(await page.evaluate(() => window.purgeCalls), [
      {workspaceId: 'fixture-bot', id: 'brief', expectedRevision: 'a'.repeat(64), confirmed: true},
    ]);
    await complete('ok');
    await saved.waitFor();
    await emit();
    await expectReadCount(12);
    await complete('error');
    await memoryList.waitFor({ state: 'detached' });
    await page.locator('.ui-form-feedback[role="alert"]').waitFor();
    assert.deepEqual(errors, []);
  } finally {
    await app.close();
  }
});
