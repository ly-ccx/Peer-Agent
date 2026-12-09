import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdirSync, mkdtempSync, readdirSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';
import { build } from 'vite';
import { launchElectronTest, electronTestWindowPath } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const reportPath = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-299-resource-pane-perf/report.json';

function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  if (!sorted.length) return null;
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

const preload = `
  window.__inlineMarkdownRenders = 0;
  window.__transcriptRenders = 0;
  window.__ipc = { readFile: [], list: [], history: [] };
  const resourceEdits = {
    list(query) { window.__ipc.list.push(performance.now()); return Promise.resolve({ ok: true, drafts: [], operations: [], nextCursor: null }); },
    history() { return Promise.resolve({ ok: true, items: [] }); },
    readSnapshot() { return Promise.resolve({ ok: false }); },
  };
  const api = {
    initialSettings: {},
    resourceEdits,
    readFile(_path, _root, _rel, reference) {
      window.__ipc.readFile.push({ at: performance.now(), path: reference && reference.path });
      return Promise.resolve({ ok: true, metadataOnly: true, resolvedPath: (reference && reference.path) || '/tmp/ws/note.md', content: '' });
    },
    resourceWindowHistory() {
      window.__ipc.history.push(performance.now());
      return Promise.resolve({ ok: true, entries: [] });
    },
    updateSettings() { return Promise.resolve({ ok: true }); },
    getShortcutStatus() { return Promise.resolve({ bindings: {} }); },
    resourcePresentation: {
      readLayout() { return Promise.resolve({ ok: true, snapshot: null }); },
      writeLayout() { return Promise.resolve({ ok: true }); },
    },
    onShortcutsChanged() { return () => {}; },
    onAppearanceChanged() { return () => {}; },
    onUpdaterEvent() { return () => {}; },
    onWorkspacesChanged() { return () => {}; },
    onRuntimeEvent() { return () => {}; },
  };
  const extras = new Map();
  const unsubscribe = () => {};
  window.peerAgent = new Proxy(api, {
    get(target, prop) {
      if (prop in target) return target[prop];
      if (typeof prop === 'symbol') return undefined;
      if (!extras.has(prop)) {
        const name = String(prop);
        extras.set(prop, name.startsWith('on') && name[2] === name[2]?.toUpperCase()
          ? () => unsubscribe
          : () => Promise.resolve({ ok: false }));
      }
      return extras.get(prop);
    },
  });
  const recent = Array.from({ length: 12 }, (_, index) => JSON.stringify({ kind: 'document', path: '/tmp/ws/note-' + index + '.md' }));
  localStorage.setItem('peer.resource-workspace.v1:conv', JSON.stringify({ order: ['launcher'], recent }));
`;

test('hidden resource pane toggles do not rerender markdown or animate width', { timeout: 180000 }, async () => {
  const output = mkdtempSync(path.join(os.tmpdir(), 'item-299-resource-pane-'));
  const report = {
    inlineMarkdownRerendersOnToggle: null,
    workbenchPanelWidthTransition: null,
    openFrameLatencyMs: null,
    maxFrameGapMs: null,
    pageErrors: [],
    consoleErrors: [],
    windowVisible: null,
    windowFocused: null,
    cycles: [],
    ipc: null,
    motionAllowed: null,
  };
  let app;
  let page;
  try {
    await build({
      root: desktop,
      configFile: path.join(desktop, 'vite.config.ts'),
      base: './',
      mode: 'production',
      logLevel: 'error',
      build: {
        outDir: output,
        emptyOutDir: true,
        target: 'esnext',
        cssCodeSplit: false,
        rollupOptions: {
          input: path.join(desktop, 'scripts/item-299-resource-pane-fixture.tsx'),
          output: { entryFileNames: 'fixture.js' },
        },
      },
    });
    const css = readdirSync(path.join(output, 'assets')).filter((name) => name.endsWith('.css'))
      .map((name) => `<link rel="stylesheet" href="./assets/${name}">`).join('');
    writeFileSync(path.join(output, 'index.html'), `<!doctype html><html data-theme="light"><meta charset="utf-8"><style>html,body,#root{height:100%;margin:0}</style>${css}<body><div id="root"></div><script>${preload}</script><script type="module" src="./fixture.js"></script></body></html>`);
    const launcher = path.join(output, 'main.cjs');
    writeFileSync(launcher, `
      const { app, BrowserWindow } = require('electron');
      const { setupElectronFixtureWindows } = require(${JSON.stringify(electronTestWindowPath)});
      const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
      app.setPath('userData', ${JSON.stringify(path.join(output, 'app-data'))});
      app.whenReady().then(async () => {
        const win = createWindow({
          width: 1600, height: 1000, show: false,
          webPreferences: { contextIsolation: true, nodeIntegration: false, sandbox: true, backgroundThrottling: false },
        });
        await win.loadFile(${JSON.stringify(path.join(output, 'index.html'))});
      });
      app.on('window-all-closed', () => app.quit());
    `);
    app = await launchElectronTest({
      executablePath: process.env.PEER_TEST_ELECTRON ?? require('electron'),
      args: [launcher],
      timeout: 30000,
      env: { ...process.env, PEER_ELECTRON_SHOW_WINDOW: '0', NODE_ENV: 'production' },
    });
    page = await app.firstWindow();
    page.on('pageerror', (error) => report.pageErrors.push(error.stack || String(error)));
    page.on('console', (message) => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
    const browserWindow = await app.browserWindow(page);
    const visibility = await browserWindow.evaluate((win) => ({ visible: win.isVisible(), focused: win.isFocused() }));
    report.windowVisible = visibility.visible;
    report.windowFocused = visibility.focused;
    await page.waitForSelector('[aria-label="工作区"]', { timeout: 20000 });
    await page.waitForFunction(() => window.__inlineMarkdownRenders === 80, null, { timeout: 20000 });
    await page.waitForTimeout(150);
    const cycles = [];
    for (let index = 0; index < 5; index += 1) {
      const sample = await page.evaluate(async () => {
        const button = document.querySelector('[aria-label="工作区"]');
        const before = window.__inlineMarkdownRenders;
        const transcriptBefore = window.__transcriptRenders;
        const readBefore = window.__ipc.readFile.length;
        const listBefore = window.__ipc.list.length;
        const historyBefore = window.__ipc.history.length;
        const longtasks = [];
        let observer;
        try {
          observer = new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) longtasks.push(entry.duration);
          });
          observer.observe({ entryTypes: ['longtask'] });
        } catch { /* Long tasks are optional in this runtime. */ }
        const closedPanel = document.querySelector('.workbench-panel.resource-workspace');
        const closedWidth = closedPanel ? closedPanel.getBoundingClientRect().width : 0;
        const clickAt = performance.now();
        button.click();
        const frames = await new Promise((resolve) => {
          const started = performance.now();
          let previous = started;
          let openLatency = null;
          let maxGap = 0;
          let openWidth = closedWidth;
          const step = (frameTime) => {
            const now = performance.now();
            const gap = frameTime - previous;
            maxGap = Math.max(maxGap, gap);
            previous = frameTime;
            const panel = document.querySelector('.workbench-panel.resource-workspace');
            const width = panel ? panel.getBoundingClientRect().width : 0;
            const opened = document.querySelector('.bot-resource-layout')?.getAttribute('data-resource-open') === 'true';
            if (openLatency == null && opened && width > closedWidth + 1) {
              openLatency = now - clickAt;
              openWidth = width;
            }
            if (now - started >= 280) resolve({ openLatency, maxGap, closedWidth, openWidth });
            else requestAnimationFrame(step);
          };
          requestAnimationFrame(step);
        });
        const panel = document.querySelector('.workbench-panel.resource-workspace');
        const transition = panel ? getComputedStyle(panel).transitionProperty : 'missing';
        const motion = document.querySelector('.bot-resource-layout')?.getAttribute('data-resource-motion') ?? null;
        const readAfterOpen = window.__ipc.readFile.slice(readBefore);
        button.click();
        await new Promise((resolve) => setTimeout(resolve, 180));
        observer?.disconnect();
        return {
          openLatency: frames.openLatency,
          maxGap: frames.maxGap,
          closedWidth: frames.closedWidth,
          openWidth: frames.openWidth,
          transition,
          motion,
          inlineDelta: window.__inlineMarkdownRenders - before,
          transcriptDelta: window.__transcriptRenders - transcriptBefore,
          readDelayMs: readAfterOpen.map((row) => row.at - clickAt),
          readCount: window.__ipc.readFile.length - readBefore,
          listCount: window.__ipc.list.length - listBefore,
          historyCount: window.__ipc.history.length - historyBefore,
          longtasks,
        };
      });
      cycles.push(sample);
    }
    report.cycles = cycles;
    report.inlineMarkdownRerendersOnToggle = cycles.reduce((sum, cycle) => sum + cycle.inlineDelta, 0);
    report.workbenchPanelWidthTransition = cycles.every((cycle) => cycle.transition === 'none') ? 'none' : cycles.map((cycle) => cycle.transition).join(',');
    const latencies = cycles.map((cycle) => cycle.openLatency).filter((value) => value != null);
    const gaps = cycles.map((cycle) => cycle.maxGap);
    report.openFrameLatencyMs = { median: median(latencies), max: latencies.length ? Math.max(...latencies) : null, samples: latencies };
    report.maxFrameGapMs = { median: median(gaps), max: gaps.length ? Math.max(...gaps) : null, samples: gaps };
    report.motionAllowed = cycles[0]?.motion ?? null;
    report.ipc = {
      firstOpenReadFileCount: cycles[0]?.readCount ?? null,
      firstOpenReadFileDelayMs: cycles[0]?.readDelayMs ?? [],
      secondOpenReadFileCount: cycles[1]?.readCount ?? null,
      firstOpenDraftListCount: cycles[0]?.listCount ?? null,
      firstOpenHistoryCount: cycles[0]?.historyCount ?? null,
    };
    assert.equal(report.inlineMarkdownRerendersOnToggle, 0);
    assert.equal(report.workbenchPanelWidthTransition, 'none');
    assert.equal(report.pageErrors.length, 0);
    assert.equal(report.consoleErrors.length, 0);
    assert.equal(report.windowVisible, false);
    assert.equal(report.windowFocused, false);
    assert.equal(report.ipc.firstOpenReadFileCount, 12);
    assert.equal(report.ipc.secondOpenReadFileCount, 0);
    assert.ok(Math.min(...report.ipc.firstOpenReadFileDelayMs) >= 25);
    assert.equal(cycles.every((cycle) => cycle.transcriptDelta === 0), true);
  } finally {
    if (app) await app.close();
    mkdirSync(path.dirname(reportPath), { recursive: true });
    writeFileSync(reportPath, JSON.stringify(report, null, 2) + '\n');
  }
});
