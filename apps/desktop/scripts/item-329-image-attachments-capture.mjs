import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { openCraftFixture } from './craft-electron-fixture.mjs';

process.env.PEER_ELECTRON_SHOW_WINDOW = '0';

const output = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-329-image-attachments');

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
import { resolveRuntimeImageInputSupport } from '@peer-agent/protocol';
import { UserBubble } from './renderer/src/project-agent/conversation/UserBubble.tsx';
import { BotComposer } from './renderer/src/project-agent/conversation/BotComposer.tsx';
import { ComposerRuntimeCapsule } from './renderer/src/project-agent/conversation/ComposerRuntimeCapsule.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-model-controls.css';
import './renderer/src/project-agent/styles/conversation-runtime.css';

const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
const scene = params.get('view') === 'composer' ? 'composer' : 'rejected';
document.documentElement.dataset.theme = theme;
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
document.body.style.height = '100vh';
document.body.style.overflow = 'hidden';

const i18n = createI18n('zh-CN');

// Small embedded valid 64x64 gradient PNG data URL (rendered as a clean thumbnail).
const SAMPLE_THUMBNAIL = (() => {
  const canvas = document.createElement('canvas');
  canvas.width = 96;
  canvas.height = 96;
  const ctx = canvas.getContext('2d');
  const grad = ctx.createLinearGradient(0, 0, 96, 96);
  grad.addColorStop(0, '#c8b8a6');
  grad.addColorStop(1, '#7c8b83');
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, 96, 96);
  ctx.fillStyle = 'rgba(255,255,255,0.85)';
  ctx.fillRect(14, 18, 68, 10);
  ctx.fillRect(14, 36, 48, 8);
  ctx.fillRect(14, 52, 58, 8);
  return canvas.toDataURL('image/png');
})();

const sampleAttachment = {
  id: 'att-item-329-1',
  name: 'screenshot.png',
  mimeType: 'image/png',
  size: 38092,
  sourceKind: 'user_upload',
  kind: 'image',
  dataUrl: SAMPLE_THUMBNAIL,
};

const noImageManifest = {
  id: 'legacy_text_acp',
  displayName: 'Text-Only ACP',
  category: 'acp',
  transport: 'acp_stdio',
  icon: 'opencode',
  capabilities: { mcpInjection: false },
};
const noImageInstance = {
  instanceId: 'legacy-text-acp-default',
  manifestId: 'legacy_text_acp',
  displayName: 'Text-Only ACP',
  enabled: true,
  authMode: 'byos',
};
const noImageProbe = {
  kind: 'acp',
  instanceId: noImageInstance.instanceId,
  manifestId: noImageManifest.id,
  transport: 'acp_stdio',
  version: '1.0.0',
  protocol: 'acp_stdio',
  admitted: true,
  admissionBlockers: [],
  capabilities: {
    supportsDirectChat: true,
    supportsPersistentThread: true,
    supportsMidTurnSteer: false,
    supportsApprovalBridge: 'callback',
    supportsMcpPassthrough: false,
    supportsBrowserNative: false,
    supportsResume: true,
    supportsCancel: true,
    supportsPreDispatchRoundLimit: false,
    supportsProcessTreeContainment: true,
    supportsImageInput: false,
    quotaSource: 'log',
    models: ['text-only-v1'],
    efforts: [],
  },
  routingModels: [
    { id: 'text-only-v1', label: 'Text-Only v1', family: 'acp', supportsVision: false, reasoningEffortLevels: [], defaultReasoningEffort: null },
  ],
  admissionCode: null,
  diagnostic: null,
  elapsedMs: 10,
};

const agyManifest = {
  id: 'antigravity_acp',
  displayName: 'Google Antigravity',
  category: 'acp',
  transport: 'acp_stdio',
  icon: 'antigravity_acp',
  capabilities: { mcpInjection: false },
};
const agyInstance = {
  instanceId: 'antigravity-acp-default',
  manifestId: 'antigravity_acp',
  displayName: 'Google Antigravity',
  enabled: true,
  authMode: 'byos',
};
const agyProbe = {
  ...noImageProbe,
  instanceId: agyInstance.instanceId,
  manifestId: agyManifest.id,
  capabilities: { ...noImageProbe.capabilities, supportsImageInput: true, models: ['gemini-4-neon'] },
  routingModels: [
    { id: 'gemini-4-neon', label: 'Gemini 4 Neon', family: 'antigravity_acp', supportsVision: true, reasoningEffortLevels: ['high'], defaultReasoningEffort: 'high' },
  ],
};

const entries = [
  { manifest: noImageManifest, instance: noImageInstance, source: 'configured', probe: noImageProbe },
  { manifest: agyManifest, instance: agyInstance, source: 'configured', probe: agyProbe },
];
const directory = { entries, snapshot: { defaultInstanceId: noImageInstance.instanceId }, manifests: [], probes: {}, checking: new Set() };
const modelControls = {
  views: {}, models: [], pending: null, loaded: true, busy: false, readError: '', saveError: '', error: '',
  path: '', pathExists: false, reading: false, retry() {}, reload() {}, discard() {}, save: async () => {},
};

function RejectedScene() {
  const rejectedMessage = {
    id: 'pending-item-329',
    role: 'user',
    kind: 'user_input',
    content: '?',
    inputId: 'item-329-rejected-1',
    pending: 'rejected',
    rejectionCode: 'CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED',
    createdAt: '2026-12-10T06:52:23.000Z',
    attachments: [sampleAttachment],
    quoteRefs: [],
    dispositions: [],
  };
  return (
    <div style={{
      height: '100vh', display: 'flex', flexDirection: 'column', justifyContent: 'center',
      alignItems: 'center', padding: '40px', background: 'var(--paper-base)', boxSizing: 'border-box',
    }}>
      <div className="bot-messages" style={{ width: 'min(760px, 100%)', display: 'flex', flexDirection: 'column', gap: '16px' }}>
        <UserBubble
          message={rejectedMessage}
          workspaceId="ws-item-329"
          replied={false}
          i18n={i18n}
          anchors={new Map()}
          onJump={() => {}}
          onRetry={() => {}}
          onRestoreToDraft={async () => ({ ok: true })}
          onDiscard={async () => ({ ok: true })}
          onLocateSession={() => {}}
        />
      </div>
    </div>
  );
}

function ComposerHintScene() {
  const [draft, setDraft] = useState({
    text: '?',
    quote: null,
    attachments: [sampleAttachment],
  });
  const [binding, setBinding] = useState({
    kind: 'acp',
    instanceId: noImageInstance.instanceId,
    acpProductId: noImageManifest.id,
  });
  const row = entries.find((item) => item.instance.instanceId === binding.instanceId) ?? entries[0];
  const imageUnsupported = resolveRuntimeImageInputSupport(binding.kind, row.probe?.capabilities, row.probe?.routingModels) === false;
  const threadRuntime = {
    conversationId: 'conv-item-329',
    runtimeState: 'locked',
    lockedRuntime: {
      kind: binding.kind,
      instanceId: row.instance.instanceId,
      manifestId: row.manifest.id,
      accountScopeFingerprint: 'fp-item-329',
      lockedAt: '2026-12-10T06:52:23.000Z',
    },
  };
  return (
    <div style={{
      height: '100vh', display: 'flex', flexDirection: 'column', justifyContent: 'flex-end',
      alignItems: 'center', padding: '40px', background: 'var(--paper-base)', boxSizing: 'border-box',
    }}>
      <div style={{ width: 'min(760px, 100%)' }}>
        <BotComposer
          i18n={i18n}
          botName="Peer"
          draft={draft}
          onDraftChange={(patch) => setDraft((prev) => ({ ...prev, ...patch }))}
          ready
          quote=""
          onQuoteRemove={() => {}}
          onSend={() => {}}
          imageUnsupportedHint={imageUnsupported ? i18n.t('projectAgent.chat.composerImageUnsupportedHint') : null}
          modelControls={
            <div className="bot-model-toolbar">
              <ComposerRuntimeCapsule
                session={{ edit(patch) { if (patch?.runtimeOverride) setBinding(patch.runtimeOverride); } }}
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
                onPersistRuntime={() => {}}
              />
            </div>
          }
        />
      </div>
    </div>
  );
}

createRoot(document.getElementById('root')).render(scene === 'composer' ? <ComposerHintScene /> : <RejectedScene />);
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
  page.on('console', (message) => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', (error) => report.pageErrors.push(error.message));

  const nativeWindow = await app.browserWindow(page);
  const windowState = await nativeWindow.evaluate((win) => ({ visible: win.isVisible(), focused: win.isFocused() }));
  report.windowVisible = windowState.visible;
  report.windowFocused = windowState.focused;
  assert.equal(report.windowVisible, false, 'Electron test window must remain hidden');
  assert.equal(report.windowFocused, false, 'Electron test window must remain unfocused');

  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 780, deviceScaleFactor: 2, mobile: false });

  async function capture(filename, view, theme, inspectFn) {
    await open(view, theme, 'zh-CN');
    await page.waitForTimeout(260);
    await page.evaluate(() => document.fonts.ready);
    const info = await page.evaluate(inspectFn);
    report.checks[filename] = info;
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    await writeFile(path.join(output, filename), Buffer.from(data, 'base64'));
    report.screenshots.push(filename);
    return info;
  }

  const inspectRejected = () => {
    const marks = document.querySelector('.bot-user-marks');
    const text = marks?.textContent?.trim() ?? '';
    const buttons = [...document.querySelectorAll('.bot-user-marks button')].map((el) => el.textContent?.trim() ?? '');
    const marksRect = marks?.getBoundingClientRect();
    const img = document.querySelector('.bot-attachment-image img');
    return {
      theme: document.documentElement.dataset.theme,
      text,
      buttons,
      hasSpecificReason: text.includes('当前引擎不支持图片附件'),
      hasGenericFallback: text.includes('消息未被接收，请修改后重发'),
      hasThumbnail: Boolean(img && img.complete && img.naturalWidth > 0),
      clipped: marks ? marks.scrollWidth > marks.clientWidth + 1 : true,
      visibleInViewport: Boolean(marksRect && marksRect.height > 0 && marksRect.right <= window.innerWidth),
    };
  };

  const inspectComposer = () => {
    const warning = document.querySelector('.bot-attachment-warning');
    const composer = document.querySelector('.bot-composer');
    const text = warning?.textContent?.trim() ?? '';
    const warnRect = warning?.getBoundingClientRect();
    const compRect = composer?.getBoundingClientRect();
    const style = warning ? getComputedStyle(warning) : null;
    const img = document.querySelector('.bot-attachment-image img');
    return {
      theme: document.documentElement.dataset.theme,
      text,
      hasHint: text.includes('当前引擎不支持图片附件') && text.includes('切换至支持图片的引擎'),
      hasGenericFallback: text.includes('消息未被接收，请修改后重发'),
      hasThumbnail: Boolean(img && img.complete && img.naturalWidth > 0),
      borderWidth: style?.borderTopWidth ?? '',
      insideComposer: Boolean(warnRect && compRect && warnRect.left >= compRect.left - 1 && warnRect.right <= compRect.right + 1),
      clipped: warning ? warning.scrollWidth > warning.clientWidth + 1 : true,
    };
  };

  for (const [file, view, theme] of [
    ['01-rejected-image-reason-paper.png', 'rejected', 'light'],
    ['02-rejected-image-reason-obsidian.png', 'rejected', 'dark'],
  ]) {
    const info = await capture(file, view, theme, inspectRejected);
    assert.equal(info.hasSpecificReason, true, `${file}: missing specific reason`);
    assert.equal(info.hasGenericFallback, false, `${file}: leaked generic fallback`);
    assert.equal(info.hasThumbnail, true, `${file}: thumbnail missing`);
    assert.equal(info.buttons.includes('放回输入框'), true, `${file}: missing restore button`);
    assert.equal(info.buttons.includes('删除'), true, `${file}: missing delete button`);
    assert.equal(info.clipped, false, `${file}: text clipped`);
    assert.equal(info.visibleInViewport, true, `${file}: outside viewport`);
  }

  for (const [file, view, theme] of [
    ['03-composer-image-unsupported-hint-paper.png', 'composer', 'light'],
    ['04-composer-image-unsupported-hint-obsidian.png', 'composer', 'dark'],
  ]) {
    const info = await capture(file, view, theme, inspectComposer);
    assert.equal(info.hasHint, true, `${file}: missing composer image unsupported hint`);
    assert.equal(info.hasGenericFallback, false, `${file}: leaked generic fallback`);
    assert.equal(info.hasThumbnail, true, `${file}: thumbnail missing`);
    assert.equal(info.borderWidth, '0px', `${file}: hint must be single-layer borderless text`);
    assert.equal(info.insideComposer, true, `${file}: hint outside composer bounds`);
    assert.equal(info.clipped, false, `${file}: hint clipped`);
  }

  assert.deepEqual(report.pageErrors, [], `pageErrors: ${report.pageErrors.join('; ')}`);
  assert.deepEqual(report.consoleErrors, [], `consoleErrors: ${report.consoleErrors.join('; ')}`);
  await writeFile(path.join(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);
  console.log(JSON.stringify(report, null, 2));
} finally {
  for (const cleanup of cleanups.reverse()) {
    await cleanup();
  }
}
