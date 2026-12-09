// Hidden, unfocused capture of the mobile-download popover and settings row.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-304-mobile-download';

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({ ok: true });
  const view = () => new URLSearchParams(location.search).get('view') || 'off';
  const now = () => Date.now();
  function status() {
    const mode = view();
    const enabled = mode === 'pair';
    return {
      ok: true,
      enabled,
      revision: 4,
      lanDiscoveryEnabled: enabled,
      lanAdvertising: enabled,
      relayUrl: null,
      relayRoutesReady: 0,
      relayCleanupPending: 0,
      directEndpoints: [],
      directBindAddress: null,
      lanListener: enabled ? '127.0.0.1:0' : null,
      directListener: null,
      candidateEndpoints: enabled ? [{ kind: 'lanMdns', service: '_peer._tcp' }] : [],
      hostId: 'host-1',
      hostDisplayName: 'Peer',
      hostEd25519PubKey: 'pub',
      deviceCount: enabled ? 1 : 0,
      activeConnections: enabled ? [{ deviceId: 'iphone', channel: 'lan', connectedAtMs: now() }] : [],
      pendingConfirmations: [],
    };
  }
  function devices() {
    if (view() !== 'pair') return { ok: true, revision: 4, hostId: 'host-1', devices: [] };
    return {
      ok: true,
      revision: 4,
      hostId: 'host-1',
      devices: [{
        deviceId: 'iphone',
        deviceName: 'Yinliang 的 iPhone 16 Pro',
        pairedAtMs: now() - 86_400_000,
        lastActiveAtMs: now(),
        channel: 'lan',
        activeConnections: 1,
      }],
    };
  }
  window.peerAgent = new Proxy({
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
    remoteAccessStatus: async () => status(),
    remoteAccessListDevices: async () => devices(),
    remoteAccessSetConfig: async (patch) => ({ ...status(), ...patch, ok: true, revision: 4, hostId: 'host-1' }),
    remoteAccessCreatePairing: async () => ({
      ok: true,
      pairingId: 'pair-1',
      expiresAtMs: now() + 180_000,
      ttlMs: 180_000,
      candidateEndpoints: [{ kind: 'lanMdns', service: '_peer._tcp' }],
      uri: 'peer://pair/demo',
      qr: 'peer://pair/demo',
    }),
    openBrowserExternal: async () => ({ ok: true }),
  }, {
    get(target, prop) {
      if (prop === 'then') return undefined;
      if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
      if (typeof prop !== 'string') return undefined;
      if (prop.startsWith('on')) return off;
      return ok;
    },
  });
}

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { PeerIcon } from './renderer/src/ui/icons/PeerIcon.tsx';
import { MobileRemoteEntry } from './renderer/src/project-agent/MobileRemotePopover.tsx';
import { MobileRemoteAccess } from './renderer/src/app/components/settings/MobileRemoteAccess.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/ui/settings/frost-settings.css';

const params = new URLSearchParams(location.search);
const lang = params.get('lang') || 'zh-CN';
document.documentElement.lang = lang;
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.os = 'darwin';
document.body.style.margin = '0';
document.body.style.height = '100%';
const i18n = createI18n(lang);
function Fixture() {
  if (params.get('view') === 'settings') {
    return <div className="settings-content" style={{ minHeight: '100vh' }}>
      <MobileRemoteAccess i18n={i18n} />
    </div>;
  }
  return <div className="bot-shell" style={{ '--peer-bot-list-width': '248px' }}>
    <aside className="bot-column">
      <div className="bot-list" />
      <footer className="bot-column-footer">
        <button type="button" className="bot-settings-button">
          <PeerIcon name="settings" size={14} />
          <span>设置</span>
        </button>
        <button type="button" className="bot-usage-button" aria-label="额度与用量">
          <PeerIcon name="usageChart" size={15} />
        </button>
        <MobileRemoteEntry i18n={i18n} onOpenRemoteSettings={() => {}} />
        <span className="bot-footer-spacer" />
        <div className="ws-footer-version">
          <span className="bot-version-subtitle">v0.1.0-rc.55</span>
        </div>
      </footer>
    </aside>
    <section className="bot-main">
      <header className="bot-main-head"><span className="bot-main-title">peer-dev</span></header>
    </section>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function measure(kind) {
  const pop = document.querySelector('.mobile-remote-popover');
  const popBox = pop?.getBoundingClientRect();
  const qr = document.querySelector(kind === 'settings' ? '.security-download .mobile-remote-qr' : '.mobile-remote-popover .mobile-remote-qr');
  const qrBox = qr?.getBoundingClientRect();
  const downloadButtons = [...document.querySelectorAll('button')].filter(button => (button.textContent || '').includes('下载手机端'));
  const text = (kind === 'settings' ? document.querySelector('.security-page') : pop)?.textContent || '';
  return {
    placed: pop?.dataset.placed === 'true',
    offStateDownloadButtonCount: downloadButtons.length,
    footerHasEncryption: Boolean(pop?.querySelector('.mobile-remote-e2ee')?.textContent?.includes('端到端加密')),
    downloadQrWidth: qrBox ? Math.round(qrBox.width) : null,
    downloadQrHeight: qrBox ? Math.round(qrBox.height) : null,
    popoverTop: popBox ? popBox.top : null,
    popoverBottom: popBox ? popBox.bottom : null,
    viewportHeight: window.innerHeight,
    popoverInsideViewport: Boolean(popBox) && popBox.top >= 8 && popBox.bottom <= window.innerHeight - 8,
    hasAndroidStatus: text.includes('Android') && text.includes('APK'),
    hasIosHonestStatus: text.includes('TestFlight'),
    text,
  };
}

test('hidden unfocused Electron captures the mobile download loop', { timeout: 240_000 }, async (t) => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1280, height: 1000 });
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
  const report = {
    windowVisible: null,
    windowFocused: null,
    pageErrors,
    consoleErrors,
    offStateDownloadButtonCount: null,
    downloadQrWidth: null,
    downloadQrHeight: null,
    popoverInsideViewport: null,
    hasAndroidStatus: null,
    hasIosHonestStatus: null,
    windows: [],
    scenes: {},
  };
  const blur = () => app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    win.blur();
    return { visible: win.isVisible(), focused: win.isFocused() };
  });
  const settle = async () => {
    await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
  };

  try {
    async function popoverScene(theme, file, openDownload) {
      await open('off', theme, 'zh-CN');
      await page.locator('.bot-remote-button').click();
      await page.locator('.mobile-remote-popover[data-placed="true"]').waitFor();
      await page.getByRole('button', { name: '开启并生成二维码' }).waitFor();
      await settle();
      if (!openDownload) {
        const windowState = await blur();
        const metrics = await page.evaluate(measure, 'off');
        report.windows.push(windowState);
        report.scenes[file] = metrics;
        await page.screenshot({ path: path.join(output, file), animations: 'disabled' });
        return { windowState, metrics };
      }
      await page.getByRole('button', { name: '下载手机端' }).click();
      await page.getByText('获取 Peer 手机端').waitFor();
      await page.locator('.mobile-remote-popover[data-placed="true"] .mobile-remote-qr').waitFor();
      await settle();
      const windowState = await blur();
      const metrics = await page.evaluate(measure, 'download');
      report.windows.push(windowState);
      report.scenes[file] = metrics;
      await page.screenshot({ path: path.join(output, file), animations: 'disabled' });
      return { windowState, metrics };
    }

    const off = await popoverScene('light', '01-popover-off-paper.png', false);
    const paper = await popoverScene('light', '02-popover-download-paper.png', true);
    const dark = await popoverScene('dark', '03-popover-download-obsidian.png', true);

    await open('settings', 'light', 'zh-CN');
    await page.getByRole('button', { name: '扫码下载' }).click();
    await page.getByText('https://ly-ccx.github.io/Peer-Agent/#download-mobile').waitFor();
    await page.locator('.security-download .mobile-remote-qr').scrollIntoViewIfNeeded();
    await settle();
    const settingsWindow = await blur();
    const settings = await page.evaluate(measure, 'settings');
    report.windows.push(settingsWindow);
    report.scenes['04-settings-remote-download-paper.png'] = settings;
    await page.screenshot({ path: path.join(output, '04-settings-remote-download-paper.png'), animations: 'disabled' });

    report.windowVisible = report.windows.some(item => item.visible);
    report.windowFocused = report.windows.some(item => item.focused);
    report.offStateDownloadButtonCount = off.metrics.offStateDownloadButtonCount;
    report.downloadQrWidth = paper.metrics.downloadQrWidth;
    report.downloadQrHeight = paper.metrics.downloadQrHeight;
    report.popoverInsideViewport = paper.metrics.popoverInsideViewport && dark.metrics.popoverInsideViewport;
    report.hasAndroidStatus = paper.metrics.hasAndroidStatus && settings.hasAndroidStatus;
    report.hasIosHonestStatus = paper.metrics.hasIosHonestStatus && settings.hasIosHonestStatus;

    assert.equal(report.windowVisible, false);
    assert.equal(report.windowFocused, false);
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);
    assert.equal(off.metrics.offStateDownloadButtonCount, 1);
    assert.equal(off.metrics.footerHasEncryption, true);
    assert.equal(off.metrics.text.includes('下载手机端'), true);
    assert.equal(paper.metrics.downloadQrWidth, 108);
    assert.equal(paper.metrics.downloadQrHeight, 108);
    assert.equal(dark.metrics.downloadQrWidth, 108);
    assert.equal(dark.metrics.downloadQrHeight, 108);
    assert.equal(settings.downloadQrWidth, 108);
    assert.equal(settings.downloadQrHeight, 108);
    assert.equal(paper.metrics.popoverInsideViewport, true, JSON.stringify(paper.metrics));
    assert.equal(dark.metrics.popoverInsideViewport, true, JSON.stringify(dark.metrics));
    assert.equal(paper.metrics.hasAndroidStatus, true);
    assert.equal(paper.metrics.hasIosHonestStatus, true);
    assert.equal(paper.metrics.text.includes('返回连接'), true);
    assert.equal(paper.metrics.text.includes('复制链接'), true);
    assert.equal(paper.metrics.text.includes('在浏览器打开下载页'), true);
    assert.equal(settings.text.includes('Peer 手机端客户端'), true);
    assert.equal(settings.text.includes('收起扫码'), true);
  } finally {
    await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2));
  }
});
