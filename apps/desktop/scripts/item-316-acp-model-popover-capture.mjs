import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-316-acp-model-popover');

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({});
  window.peerAgent = new Proxy({
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
    runtimeManifestsList: async () => ({ manifests: [] }),
    runtimeInstancesList: async () => ({
      schemaVersion: 1, revision: 1, defaultInstanceId: 'antigravity-acp-default',
      instances: [], discoveredInstances: [],
    }),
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
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ComposerRuntimeCapsule } from './renderer/src/project-agent/conversation/ComposerRuntimeCapsule.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-model-controls.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
document.body.style.height = '100vh';
document.body.style.overflow = 'hidden';
const view = params.get('view') || 'loaded';
const i18n = createI18n('zh-CN');
const manifest = {
  id: 'antigravity_acp',
  displayName: 'Google Antigravity',
  category: 'acp',
  transport: 'acp_stdio',
  icon: 'antigravity_acp',
  capabilities: { mcpInjection: false },
};
const instance = {
  instanceId: 'antigravity-acp-default',
  manifestId: 'antigravity_acp',
  displayName: 'Google Antigravity',
  enabled: true,
  authMode: 'byos',
};
const loaded = view !== 'auth';
const models = loaded ? [
  'gemini-4-neon', 'gemini-4-carbon', 'gemini-4-hydrogen',
  'gemini-pro-orchestrator-neon', 'gemini-pro-orchestrator',
  'gemini-pro-orchestrator-argon', 'claude-opus-5-5', 'claude-sonnet-5-5',
] : [];
const efforts = loaded ? ['low', 'medium', 'high', 'xhigh'] : [];
const probe = {
  kind: 'acp',
  instanceId: instance.instanceId,
  manifestId: manifest.id,
  transport: 'acp_stdio',
  version: loaded ? '1.5.27' : '1.5.2',
  protocol: 'acp_stdio',
  admitted: loaded,
  admissionBlockers: [],
  capabilities: {
    supportsDirectChat: true, supportsPersistentThread: true, supportsMidTurnSteer: false,
    supportsApprovalBridge: 'callback', supportsMcpPassthrough: false, supportsBrowserNative: false,
    supportsResume: true, supportsCancel: true, supportsPreDispatchRoundLimit: false,
    supportsProcessTreeContainment: true, quotaSource: 'log', models, efforts,
  },
  routingModels: models.map(id => ({ id, label: id, family: 'antigravity_acp', supportsVision: false, reasoningEffortLevels: efforts, defaultReasoningEffort: 'high' })),
  admissionCode: loaded ? null : 'runtime_acp_auth_required',
  diagnostic: loaded ? null : 'runtime_acp_auth_required',
  elapsedMs: 12,
};
const entry = { manifest, instance, source: 'configured', probe };
const directory = { entries: [entry], snapshot: { defaultInstanceId: instance.instanceId }, manifests: [], probes: {}, checking: new Set() };
const modelControls = { views: {}, models: [], pending: null, loaded: true, busy: false, readError: '', saveError: '', error: '', path: '', pathExists: false, reading: false, retry() {}, reload() {}, discard() {}, save: async () => {} };
function Fixture() {
  return <div style={{ height: '100vh', display: 'flex', flexDirection: 'column', background: 'var(--paper-base)' }}>
    <div style={{ flex: '1 1 auto' }} />
    <div style={{ padding: '0 28px 28px' }}>
      <ComposerRuntimeCapsule
        session={{ edit() {} }}
        directory={directory}
        threadRuntime={{ runtimeState: 'empty' }}
        row={entry}
        binding={{ kind: 'acp', instanceId: instance.instanceId, acpProductId: 'antigravity_acp', effort: loaded ? 'high' : undefined }}
        runtimeReady
        global={false}
        preserved={false}
        generating={false}
        policy={null}
        modelControls={modelControls}
        i18n={i18n}
        zh
        onPending={() => {}}
        onOpenRuntimes={() => {}}
        onRequestDialog={() => {}}
      />
    </div>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

const report = {
  windowVisible: null,
  windowFocused: null,
  pageErrors: [],
  consoleErrors: [],
  screenshots: [],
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
  const windowState = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  report.windowVisible = windowState.visible;
  report.windowFocused = windowState.focused;
  assert.equal(report.windowVisible, false);
  assert.equal(report.windowFocused, false);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 780, deviceScaleFactor: 2, mobile: false });

  async function shot(view, theme, filename, ready) {
    await open(view, theme);
    await page.locator('.unified-runtime-trigger').click();
    await page.waitForFunction(ready);
    await page.evaluate(() => document.fonts.ready);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    await writeFile(path.join(output, filename), Buffer.from(data, 'base64'));
    report.screenshots.push(filename);
  }

  await shot('loaded', 'dark', '01-agy-models-loaded-obsidian.png', () =>
    document.body.innerText.includes('gemini-4-neon') && document.body.innerText.includes('引擎默认模型'));
  await shot('auth', 'dark', '02-agy-auth-required-obsidian.png', () =>
    document.body.innerText.includes('该引擎当前未登录，暂无法拉取可用模型')
    && document.body.innerText.includes('重新探测')
    && document.body.innerText.includes('前往设置'));
  await shot('loaded', 'light', '03-agy-models-loaded-paper.png', () =>
    document.body.innerText.includes('gemini-4-neon') && document.documentElement.dataset.theme === 'light');
  assert.deepEqual(report.pageErrors, []);
  assert.deepEqual(report.consoleErrors, []);
  await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);
  console.log(JSON.stringify({ output, ...report }));
} finally {
  for (const cleanup of cleanups.reverse()) await cleanup();
}
