import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { openCraftFixture } from './craft-electron-fixture.mjs';

process.env.PEER_ELECTRON_SHOW_WINDOW = '0';

const output = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-327-seamless-runtime-switch');

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({});
  window.peerAgent = new Proxy({
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
    runtimeInstancesProbe: async () => ({ revision: 1, probes: [] }),
  }, {
    get(target, prop) {
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (typeof prop === 'string' && prop.startsWith('on')) return off;
      return ok;
    },
  });
}

const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ComposerRuntimeCapsule } from './renderer/src/project-agent/conversation/ComposerRuntimeCapsule.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-model-controls.css';
import './renderer/src/project-agent/styles/conversation-runtime.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
document.body.style.height = '100vh';
document.body.style.overflow = 'hidden';

const i18n = createI18n('zh-CN');
const labels = [
  ['gemini-4-neon', 'Gemini 4 Neon'],
  ['gemini-4-carbon', 'Gemini 4 Carbon'],
  ['gemini-4-hydrogen', 'Gemini 4 Hydrogen'],
  ['gemini-pro-orchestrator-neon', 'Gemini Pro Orchestrator Neon'],
  ['gemini-pro-orchestrator', 'Gemini Pro Orchestrator'],
  ['gemini-pro-orchestrator-argon', 'Gemini Pro Orchestrator Argon'],
  ['claude-opus-5-5', 'Claude Opus 5.5'],
  ['claude-sonnet-5-5', 'Claude Sonnet 5.5'],
];
const models = labels.map(([id]) => id);
const efforts = ['low', 'medium', 'high', 'xhigh'];

const agyManifest = {
  id: 'antigravity_acp', displayName: 'Google Antigravity', category: 'acp', transport: 'acp_stdio',
  icon: 'antigravity_acp', capabilities: { mcpInjection: false },
};
const agyInstance = {
  instanceId: 'antigravity-acp-default', manifestId: 'antigravity_acp', displayName: 'Google Antigravity',
  enabled: true, authMode: 'byos',
};
const agyProbe = {
  kind: 'acp', instanceId: agyInstance.instanceId, manifestId: agyManifest.id, transport: 'acp_stdio',
  version: '1.5.27', protocol: 'acp_stdio', admitted: true, admissionBlockers: [],
  capabilities: {
    supportsDirectChat: true, supportsPersistentThread: true, supportsMidTurnSteer: false,
    supportsApprovalBridge: 'callback', supportsMcpPassthrough: false, supportsBrowserNative: false,
    supportsResume: true, supportsCancel: true, supportsPreDispatchRoundLimit: false,
    supportsProcessTreeContainment: true, quotaSource: 'log', models, efforts,
  },
  routingModels: labels.map(([id, label]) => ({
    id, label, family: 'antigravity_acp', supportsVision: false, reasoningEffortLevels: efforts, defaultReasoningEffort: 'high',
  })),
  admissionCode: null, diagnostic: null, elapsedMs: 12,
};

const codexManifest = {
  id: 'codex', displayName: 'Codex CLI', category: 'native_cli', transport: 'codex_app_server',
  icon: 'codex', capabilities: { mcpInjection: true },
};
const codexInstance = {
  instanceId: 'codex-default', manifestId: 'codex', displayName: 'Codex CLI', enabled: true, authMode: 'byos',
};
const codexProbe = {
  ...agyProbe, kind: 'codex', instanceId: 'codex-default', manifestId: 'codex', transport: 'codex_app_server',
  version: '0.1.0', protocol: 'codex_app_server',
  capabilities: { ...agyProbe.capabilities, models: ['gpt-5.4', 'gpt-5.4-mini'], efforts: ['low', 'medium', 'high'] },
  routingModels: [
    { id: 'gpt-5.4', label: 'GPT-5.4', family: 'codex', supportsVision: false, reasoningEffortLevels: ['low', 'medium', 'high'], defaultReasoningEffort: 'high' },
    { id: 'gpt-5.4-mini', label: 'GPT-5.4 Mini', family: 'codex', supportsVision: false, reasoningEffortLevels: ['low', 'medium', 'high'], defaultReasoningEffort: 'medium' },
  ],
};

const peerManifest = {
  id: 'peer', displayName: 'Peer Core', category: 'builtin', transport: 'peer',
  icon: 'peer', capabilities: { mcpInjection: true },
};
const peerInstance = {
  instanceId: 'peer-builtin', manifestId: 'peer', displayName: 'Peer Core', enabled: true, authMode: 'none',
};

const agyEntry = { manifest: agyManifest, instance: agyInstance, source: 'configured', probe: agyProbe };
const codexEntry = { manifest: codexManifest, instance: codexInstance, source: 'configured', probe: codexProbe };
const peerEntry = { manifest: peerManifest, instance: peerInstance, source: 'configured', probe: null };
const entries = [agyEntry, codexEntry, peerEntry];
const directory = { entries, snapshot: { defaultInstanceId: agyInstance.instanceId }, manifests: [], probes: {}, checking: new Set() };
const modelControls = {
  views: {}, models: [], pending: null, loaded: true, busy: false, readError: '', saveError: '', error: '',
  path: '', pathExists: false, reading: false, retry() {}, reload() {}, discard() {}, save: async () => {},
};

window.__item327 = { persisted: [] };

function Stage() {
  const [binding, setBinding] = useState({
    kind: 'acp', instanceId: agyInstance.instanceId, acpProductId: 'antigravity_acp', effort: 'high',
  });
  const [threadRuntime, setThreadRuntime] = useState({
    conversationId: 'conv-history-327',
    runtimeState: 'locked',
    lockedRuntime: {
      kind: 'acp', instanceId: agyInstance.instanceId, manifestId: 'antigravity_acp',
      accountScopeFingerprint: 'fp-agy', lockedAt: '2026-12-10T00:00:00.000Z',
    },
  });
  const row = entries.find(item => item.instance.instanceId === binding.instanceId) ?? agyEntry;
  return <div style={{ height: '100vh', display: 'flex', flexDirection: 'column', background: 'var(--paper-base)' }}>
    <div style={{ flex: '1 1 auto' }} />
    <div style={{ padding: '0 28px 28px', display: 'flex', justifyContent: 'flex-end' }}>
      <div className="bot-composer-bar">
        <div className="bot-model-toolbar">
          <ComposerRuntimeCapsule
            session={{
              edit(patch) {
                if (patch?.runtimeOverride) setBinding(patch.runtimeOverride);
              },
            }}
            directory={directory}
            threadRuntime={threadRuntime}
            row={row}
            binding={binding}
            runtimeReady
            global={false}
            generating={false}
            policy={null}
            modelControls={modelControls}
            i18n={i18n}
            zh
            onPending={() => {}}
            onOpenRuntimes={() => {}}
            onPersistRuntime={next => {
              window.__item327.persisted.push(next);
              const nextEntry = entries.find(item => item.instance.instanceId === next.instanceId);
              if (nextEntry) {
                setThreadRuntime(prev => ({
                  ...prev,
                  runtimeState: 'locked',
                  runtimeCandidate: next,
                  lockedRuntime: {
                    kind: next.kind,
                    instanceId: nextEntry.instance.instanceId,
                    manifestId: nextEntry.manifest.id,
                    accountScopeFingerprint: 'fp-' + nextEntry.instance.instanceId,
                    lockedAt: '2026-12-10T00:01:00.000Z',
                  },
                }));
              }
            }}
          />
        </div>
      </div>
    </div>
  </div>;
}

createRoot(document.getElementById('root')).render(<Stage />);
`;

const report = {
  windowVisible: null,
  windowFocused: null,
  pageErrors: [],
  consoleErrors: [],
  screenshots: [],
  checks: {},
};

const cleanups = [];
const t = { after(fn) { cleanups.push(fn); } };

try {
  await mkdir(output, { recursive: true });
  const harness = await openCraftFixture(t, fixture, installFixtureApi, { width: 1100, height: 780 });
  const { app, page, open } = harness;
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', error => report.pageErrors.push(error.message));
  const nativeWindow = await app.browserWindow(page);
  const windowState = await nativeWindow.evaluate(win => ({ visible: win.isVisible(), focused: win.isFocused() }));
  report.windowVisible = windowState.visible;
  report.windowFocused = windowState.focused;
  assert.equal(report.windowVisible, false);
  assert.equal(report.windowFocused, false);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 780, deviceScaleFactor: 2, mobile: false });

  async function save(filename) {
    await page.waitForFunction(() => {
      const pop = document.querySelector('.unified-runtime-pop');
      return Boolean(pop && getComputedStyle(pop).opacity === '1');
    });
    await page.waitForTimeout(280);
    await page.evaluate(() => document.fonts.ready);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    await writeFile(path.join(output, filename), Buffer.from(data, 'base64'));
    report.screenshots.push(filename);
  }

  async function inspectMainPopover() {
    return page.evaluate(() => {
      const pop = document.querySelector('.unified-runtime-pop');
      const search = document.querySelector('.unified-runtime-search');
      const engineName = document.querySelector('.unified-runtime-engine-name')?.textContent?.trim() ?? '';
      const engineHint = document.querySelector('.unified-runtime-engine .pa-dropdown-item-hint')?.textContent?.trim() ?? '';
      const triggerText = document.querySelector('.unified-runtime-trigger')?.textContent?.trim() ?? '';
      const text = pop?.textContent ?? '';
      const forbidden = ['本对话已绑定', '交接上下文', '新开空白对话', '需要新开对话', 'Locked to this chat'];
      const forbiddenFound = forbidden.filter(term => text.includes(term));
      const popRect = pop.getBoundingClientRect();
      const searchRect = search.getBoundingClientRect();
      const inside = (inner, outer) => inner.top >= outer.top - 0.5 && inner.bottom <= outer.bottom + 0.5
        && inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5;
      const models = [...document.querySelectorAll('.unified-runtime-model')];
      const efforts = [...document.querySelectorAll('.unified-runtime-effort button')];
      return {
        theme: document.documentElement.dataset.theme,
        view: pop?.getAttribute('data-view'),
        engineName,
        engineHint,
        triggerText,
        lockIconCount: document.querySelectorAll('.unified-runtime-lock, .bot-runtime-lock').length,
        confirmCardCount: document.querySelectorAll('.unified-runtime-card').length,
        handoffModalCount: document.querySelectorAll('.bot-handoff-modal').length,
        forbiddenFound,
        modelCount: models.length,
        modelsDisabled: models.filter(btn => btn.disabled || btn.getAttribute('aria-disabled') === 'true').length,
        effortCount: efforts.length,
        effortsDisabled: efforts.filter(btn => btn.disabled).length,
        searchPinned: searchRect.top >= popRect.top - 0.5 && searchRect.height > 8 && inside(searchRect, popRect),
        persistedCount: window.__item327.persisted.length,
        lastPersistedInstanceId: window.__item327.persisted.at(-1)?.instanceId ?? null,
      };
    });
  }

  // 1. Paper theme — clean popover on existing historical thread
  await open('main', 'light');
  await page.locator('.unified-runtime-trigger').click();
  await page.waitForFunction(() => {
    const pop = document.querySelector('.unified-runtime-pop');
    return Boolean(pop && pop.getAttribute('data-surface-state') === 'open' && getComputedStyle(pop).opacity === '1');
  });
  const paper = await inspectMainPopover();
  report.checks.cleanPaper = paper;
  assert.equal(paper.theme, 'light');
  assert.equal(paper.engineName, 'Google Antigravity');
  assert.ok(paper.engineHint.includes('v1.5.27'), paper.engineHint);
  assert.equal(paper.lockIconCount, 0);
  assert.equal(paper.confirmCardCount, 0);
  assert.deepEqual(paper.forbiddenFound, []);
  assert.ok(paper.modelCount >= 8, `modelCount=${paper.modelCount}`);
  assert.equal(paper.modelsDisabled, 0);
  assert.ok(paper.effortCount >= 4, `effortCount=${paper.effortCount}`);
  assert.equal(paper.effortsDisabled, 0);
  assert.equal(paper.searchPinned, true);
  await save('01-popover-clean-direct-switch-paper.png');

  // 2. Obsidian dark theme — same state
  await open('main', 'dark');
  await page.locator('.unified-runtime-trigger').click();
  await page.waitForFunction(() => {
    const pop = document.querySelector('.unified-runtime-pop');
    return Boolean(pop && pop.getAttribute('data-surface-state') === 'open' && getComputedStyle(pop).opacity === '1');
  });
  const obsidian = await inspectMainPopover();
  report.checks.cleanObsidian = obsidian;
  assert.equal(obsidian.theme, 'dark');
  assert.equal(obsidian.engineName, 'Google Antigravity');
  assert.ok(obsidian.engineHint.includes('v1.5.27'), obsidian.engineHint);
  assert.equal(obsidian.lockIconCount, 0);
  assert.equal(obsidian.confirmCardCount, 0);
  assert.deepEqual(obsidian.forbiddenFound, []);
  assert.ok(obsidian.modelCount >= 8);
  assert.equal(obsidian.modelsDisabled, 0);
  assert.ok(obsidian.effortCount >= 4);
  assert.equal(obsidian.effortsDisabled, 0);
  assert.equal(obsidian.searchPinned, true);
  await save('02-popover-clean-direct-switch-obsidian.png');

  // 3. Paper theme — click "切换" -> directly click "Codex CLI" -> instant in-place switch, zero confirm card/dialog
  await open('main', 'light');
  await page.locator('.unified-runtime-trigger').click();
  await page.locator('.unified-runtime-engine').click();
  await page.waitForFunction(() => document.querySelector('.unified-runtime-pop')?.getAttribute('data-view') === 'engines');
  await page.locator('.unified-runtime-pane-engines .unified-runtime-row', { hasText: 'Codex CLI' }).click();
  await page.waitForFunction(() => {
    const pop = document.querySelector('.unified-runtime-pop');
    const name = document.querySelector('.unified-runtime-engine-name')?.textContent?.trim();
    return pop?.getAttribute('data-view') === 'main' && name === 'Codex CLI';
  });
  const switched = await inspectMainPopover();
  report.checks.directSwitchPaper = switched;
  assert.equal(switched.theme, 'light');
  assert.equal(switched.view, 'main');
  assert.equal(switched.engineName, 'Codex CLI');
  assert.ok(switched.triggerText.includes('Codex CLI'), switched.triggerText);
  assert.equal(switched.lockIconCount, 0);
  assert.equal(switched.confirmCardCount, 0);
  assert.equal(switched.handoffModalCount, 0);
  assert.deepEqual(switched.forbiddenFound, []);
  assert.equal(switched.lastPersistedInstanceId, 'codex-default');
  assert.equal(switched.searchPinned, true);
  await save('03-popover-engines-direct-click-paper.png');

  assert.deepEqual(report.pageErrors, []);
  assert.deepEqual(report.consoleErrors, []);
  await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);
  console.log(JSON.stringify({ ok: true, output, screenshots: report.screenshots, checks: report.checks }, null, 2));
} finally {
  for (const fn of cleanups.reverse()) await fn();
}
