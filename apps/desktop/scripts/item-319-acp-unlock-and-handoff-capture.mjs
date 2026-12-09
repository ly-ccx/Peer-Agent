import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { openCraftFixture } from './craft-electron-fixture.mjs';

process.env.PEER_ELECTRON_SHOW_WINDOW = '0';

const output = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-319-acp-unlock-and-handoff');

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({});
  const peerManifest = {
    manifestVersion: 1, id: 'peer', displayName: 'Peer Core', shortDescription: 'Peer', icon: 'peer',
    category: 'builtin', transport: 'peer', discovery: { binaryNames: [] },
    authModes: [{ id: 'none', label: 'None' }], permissionMapping: {}, capabilities: { mcpInjection: true }, settingsSchema: [],
  };
  const pack = {
    packVersion: 1, sourceRuntimeInstanceId: 'antigravity-acp-default', sourceRuntimeKind: 'acp',
    sourceAttemptId: null, matterId: null, currentGoal: '继续当前工作', decisions: [], touchedFiles: [],
    fileRevisions: {}, recentTurnsSummary: '', openQuestions: [], sourceLinks: [],
  };
  window.peerAgent = new Proxy({
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
    runtimeManifestsList: async () => ({ manifests: [peerManifest] }),
    runtimeInstancesList: async () => ({
      schemaVersion: 1, revision: 1, defaultInstanceId: 'peer-builtin',
      instances: [{
        instanceId: 'peer-builtin', manifestId: 'peer', displayName: 'Peer Core', enabled: true, authMode: 'none',
      }],
      discoveredInstances: [],
    }),
    runtimeInstancesProbe: async () => ({ revision: 1, probes: [] }),
    projectConversationHandoffPreview: async () => ({
      ok: true, version: 1, sourceRevision: 'rev-319', settled: false, blockers: ['queued_input'],
      pack, byteLength: 128, truncated: false, targetAdmission: { admitted: true, revision: 1 },
    }),
  }, {
    get(target, prop) {
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (typeof prop === 'string' && prop.startsWith('on')) return off;
      return ok;
    },
  });
}

const fixture = `
import React, { useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ComposerRuntimeCapsule } from './renderer/src/project-agent/conversation/ComposerRuntimeCapsule.tsx';
import { ConversationRuntimeDialog } from './renderer/src/project-agent/conversation/ConversationRuntimeControls.tsx';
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
const view = params.get('view') || 'ready';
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
const manifest = {
  id: 'antigravity_acp', displayName: 'Google Antigravity', category: 'acp', transport: 'acp_stdio',
  icon: 'antigravity_acp', capabilities: { mcpInjection: false },
};
const instance = {
  instanceId: 'antigravity-acp-default', manifestId: 'antigravity_acp', displayName: 'Google Antigravity',
  enabled: true, authMode: 'byos',
};
const probe = {
  kind: 'acp', instanceId: instance.instanceId, manifestId: manifest.id, transport: 'acp_stdio',
  version: '1.5.27', protocol: 'acp_stdio', admitted: true, admissionBlockers: [],
  capabilities: {
    supportsDirectChat: true, supportsPersistentThread: true, supportsMidTurnSteer: false,
    supportsApprovalBridge: 'callback', supportsMcpPassthrough: false, supportsBrowserNative: false,
    supportsResume: true, supportsCancel: true, supportsPreDispatchRoundLimit: false,
    supportsProcessTreeContainment: true, quotaSource: 'log', models, efforts,
  },
  routingModels: labels.map(([id, label]) => ({ id, label, family: 'antigravity_acp', supportsVision: false, reasoningEffortLevels: efforts, defaultReasoningEffort: 'high' })),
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
  ...probe, kind: 'codex', instanceId: 'codex-default', manifestId: 'codex', version: '0.1.0',
  capabilities: { ...probe.capabilities, models: ['gpt'], efforts: [] },
  routingModels: [{ id: 'gpt', label: 'GPT', family: 'codex', supportsVision: false, reasoningEffortLevels: [], defaultReasoningEffort: 'medium' }],
};
const entry = { manifest, instance, source: 'configured', probe };
const codex = { manifest: codexManifest, instance: codexInstance, source: 'configured', probe: codexProbe };
const directory = { entries: [entry, codex], snapshot: { defaultInstanceId: instance.instanceId }, manifests: [], probes: {}, checking: new Set() };
const modelControls = { views: {}, models: [], pending: null, loaded: true, busy: false, readError: '', saveError: '', error: '', path: '', pathExists: false, reading: false, retry() {}, reload() {}, discard() {}, save: async () => {} };
const unavailable = view === 'unavailable';
const threadRuntime = unavailable
  ? { conversationId: 'conv-locked', runtimeState: 'unavailable', runtimeDiagnostic: 'runtime_account_generation_changed', lockedRuntime: { kind: 'acp', instanceId: instance.instanceId, manifestId: 'antigravity_acp', accountScopeFingerprint: 'old', lockedAt: '2026-12-09T00:00:00.000Z' } }
  : { conversationId: 'conv-locked', runtimeState: 'locked', lockedRuntime: { kind: 'acp', instanceId: instance.instanceId, manifestId: 'antigravity_acp', accountScopeFingerprint: 'new', lockedAt: '2026-12-09T00:00:00.000Z' } };
function Popover() {
  return <div style={{ height: '100vh', display: 'flex', flexDirection: 'column', background: 'var(--paper-base)' }}>
    <div style={{ flex: '1 1 auto' }} />
    <div style={{ padding: '0 28px 28px' }}>
      <ComposerRuntimeCapsule
        session={{ edit() {} }}
        directory={directory}
        threadRuntime={threadRuntime}
        row={entry}
        binding={{ kind: 'acp', instanceId: instance.instanceId, acpProductId: 'antigravity_acp', effort: 'high' }}
        runtimeReady={!unavailable}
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
function Handoff() {
  const restoreFocusRef = useRef(null);
  return <div style={{ height: '100vh', background: 'var(--paper-base)' }}>
    <button ref={restoreFocusRef} type="button">返回</button>
    <ConversationRuntimeDialog
      action="handoff"
      thread={threadRuntime}
      workspaceId="ws-319"
      zh
      restoreFocusRef={restoreFocusRef}
      onClose={() => {}}
      onOpenThread={() => {}}
      preferredTargetId="peer-builtin"
    />
  </div>;
}
createRoot(document.getElementById('root')).render(view === 'handoff' ? <Handoff /> : <Popover />);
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

function box(rect) {
  return { top: rect.top, right: rect.right, bottom: rect.bottom, left: rect.left, width: rect.width, height: rect.height };
}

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

  async function save(filename) {
    await page.waitForFunction(() => {
      const surface = document.querySelector('.bot-handoff-modal') || document.querySelector('.unified-runtime-pop');
      return Boolean(surface && getComputedStyle(surface).opacity === '1');
    });
    await page.waitForTimeout(260);
    await page.evaluate(() => document.fonts.ready);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    await writeFile(path.join(output, filename), Buffer.from(data, 'base64'));
    report.screenshots.push(filename);
  }

  async function openConfirm(theme) {
    await open('ready', theme);
    await page.locator('.unified-runtime-trigger').click();
    await page.locator('.unified-runtime-search input').fill('Codex');
    await page.locator('.unified-runtime-hit', { hasText: 'Codex CLI' }).first().click();
    await page.locator('.unified-runtime-search input').fill('');
    await page.waitForFunction(() => {
      const pop = document.querySelector('.unified-runtime-pop');
      const search = document.querySelector('.unified-runtime-search');
      const card = document.querySelector('.unified-runtime-card');
      if (!pop || !search || !card) return false;
      const popRect = pop.getBoundingClientRect();
      const searchRect = search.getBoundingClientRect();
      const cardRect = card.getBoundingClientRect();
      const text = document.body.innerText;
      return text.includes('此对话已绑定当前引擎') && text.includes('Codex CLI')
        && searchRect.top >= popRect.top - 0.5 && searchRect.height > 8
        && cardRect.height > 40
        && cardRect.top >= popRect.top - 0.5 && cardRect.bottom <= popRect.bottom + 0.5
        && cardRect.bottom <= window.innerHeight + 0.5;
    });
  }

  async function pinnedMetrics() {
    return page.evaluate(() => {
      const pop = document.querySelector('.unified-runtime-pop');
      const search = document.querySelector('.unified-runtime-search');
      const card = document.querySelector('.unified-runtime-card');
      const popRect = pop.getBoundingClientRect();
      const searchRect = search.getBoundingClientRect();
      const cardRect = card.getBoundingClientRect();
      const models = [...document.querySelectorAll('.unified-runtime-model')];
      const efforts = [...document.querySelectorAll('.unified-runtime-effort button')];
      const inside = (inner, outer) => inner.top >= outer.top - 0.5 && inner.bottom <= outer.bottom + 0.5
        && inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5;
      return {
        searchRect: { top: searchRect.top, bottom: searchRect.bottom, height: searchRect.height },
        popRect: { top: popRect.top, bottom: popRect.bottom, height: popRect.height },
        cardRect: { top: cardRect.top, bottom: cardRect.bottom, height: cardRect.height },
        viewportHeight: window.innerHeight,
        searchPinned: searchRect.top >= popRect.top - 0.5 && searchRect.height > 8 && inside(searchRect, popRect),
        modelCount: models.length,
        modelsDisabled: models.filter(button => button.disabled || button.getAttribute('aria-disabled') === 'true').length,
        effortCount: efforts.length,
        effortsDisabled: efforts.filter(button => button.disabled).length,
        cardInsidePopover: inside(cardRect, popRect),
        cardInsideViewport: cardRect.top >= 0 && cardRect.bottom <= window.innerHeight + 0.5,
      };
    });
  }

  await openConfirm('dark');
  report.checks.readyObsidian = await pinnedMetrics();
  assert.equal(report.checks.readyObsidian.searchPinned, true);
  assert.ok(report.checks.readyObsidian.modelCount >= 8);
  assert.equal(report.checks.readyObsidian.modelsDisabled, 0);
  assert.ok(report.checks.readyObsidian.effortCount >= 4);
  assert.equal(report.checks.readyObsidian.effortsDisabled, 0);
  assert.equal(report.checks.readyObsidian.cardInsidePopover, true);
  assert.equal(report.checks.readyObsidian.cardInsideViewport, true);
  await save('01-popover-confirm-search-pinned-obsidian.png');

  await open('unavailable', 'dark');
  await page.locator('.unified-runtime-trigger').click();
  await page.waitForFunction(() => document.body.innerText.includes('该引擎路径或配置已变更') && document.body.innerText.includes('交接上下文到新对话'));
  report.checks.unavailable = await page.evaluate(() => ({
    reason: document.body.innerText.includes('该引擎路径或配置已变更，已有外部会话无法直接沿用，请交接上下文到新对话。'),
    action: [...document.querySelectorAll('button')].some(button => button.textContent.includes('交接上下文到新对话') && !button.disabled),
  }));
  assert.equal(report.checks.unavailable.reason, true);
  assert.equal(report.checks.unavailable.action, true);
  await save('02-popover-unavailable-reason-obsidian.png');

  await open('handoff', 'dark');
  const discard = page.getByRole('button', { name: '放弃排队输入并交接' });
  await discard.waitFor();
  report.checks.handoff = await page.evaluate(() => {
    const button = [...document.querySelectorAll('button')].find(item => item.textContent.includes('放弃排队输入并交接'));
    return {
      note: document.body.innerText.includes('有尚未发送的排队输入'),
      enabled: Boolean(button && !button.disabled),
      refresh: [...document.querySelectorAll('button')].some(item => item.textContent.includes('重新检查') && !item.disabled),
    };
  });
  assert.equal(report.checks.handoff.note, true);
  assert.equal(report.checks.handoff.enabled, true);
  assert.equal(report.checks.handoff.refresh, true);
  await save('03-handoff-queued-escape-obsidian.png');

  await openConfirm('light');
  report.checks.readyPaper = await pinnedMetrics();
  assert.equal(report.checks.readyPaper.searchPinned, true);
  assert.equal(report.checks.readyPaper.cardInsidePopover, true);
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'light');
  await save('04-popover-and-handoff-paper.png');

  assert.deepEqual(report.pageErrors, []);
  assert.deepEqual(report.consoleErrors, []);
  await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);
  console.log(JSON.stringify({ output, windowVisible: report.windowVisible, windowFocused: report.windowFocused, screenshots: report.screenshots, checks: report.checks }));
} finally {
  for (const cleanup of cleanups.reverse()) await cleanup();
}
