// Hidden, unfocused full-shell capture of the sidebar mobile-remote popover.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-291-mobile-remote-popover';

function installFixtureApi() {
  const off = () => () => {};
  const ok = () => Promise.resolve({ ok: true });
  const view = () => new URLSearchParams(location.search).get('view') || 'pair';
  const now = () => Date.now();
  function status() {
    const mode = view();
    const enabled = mode !== 'off';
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
      deviceCount: mode === 'off' ? 0 : 1,
      activeConnections: mode === 'pair' ? [{ deviceId: 'iphone', channel: 'lan', connectedAtMs: now() }] : [],
      pendingConfirmations: mode === 'confirm' ? [{
        confirmationId: 'confirm-1', pairingId: 'pair-1', fingerprint: '482917', channel: 'lan',
      }] : [],
    };
  }
  function devices() {
    const mode = view();
    if (mode === 'off') return { ok: true, revision: 4, hostId: 'host-1', devices: [] };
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
        activeConnections: mode === 'pair' ? 1 : 0,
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
    remoteAccessConfirmPairing: async () => ({ ok: true, confirmationId: 'confirm-1' }),
    remoteAccessRevokeDevice: async (request) => ({ ok: true, deviceId: request.deviceId, revoked: true, relayCleanupPending: false }),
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
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';

const params = new URLSearchParams(location.search);
const lang = params.get('lang') || 'zh-CN';
const narrow = lang.toLowerCase().startsWith('en');
document.documentElement.lang = lang;
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.os = 'darwin';
document.body.style.margin = '0';
document.body.style.height = '100%';
const i18n = createI18n(lang);
function Fixture() {
  return <div className="bot-shell" style={{ '--peer-bot-list-width': narrow ? '240px' : '248px' }}>
    <aside className="bot-column">
      <div className="bot-list" />
      <footer className="bot-column-footer">
        <button type="button" className="bot-settings-button">
          <PeerIcon name="settings" size={14} />
          <span>{narrow ? 'Settings' : '设置'}</span>
        </button>
        <button type="button" className="bot-usage-button" aria-label="额度与用量">
          <PeerIcon name="usageChart" size={15} />
        </button>
        <MobileRemoteEntry i18n={i18n} onOpenRemoteSettings={() => {}} />
        <span className="bot-footer-spacer" />
        <div className="ws-footer-version">
          <span className="bot-version-subtitle">v0.1.0-rc.55</span>
          {narrow && <button type="button" className="bot-upgrade">Update</button>}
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

function measure() {
  const footer = document.querySelector('.bot-column-footer');
  const button = document.querySelector('.bot-remote-button');
  const pop = document.querySelector('.mobile-remote-popover');
  const footerBox = footer?.getBoundingClientRect();
  const kids = footer ? [...footer.children] : [];
  const boxes = kids.map(node => node.getBoundingClientRect());
  const tops = boxes.map(box => box.top);
  const lineSpan = boxes.length ? Math.max(...boxes.map(box => box.top + box.height)) - Math.min(...tops) : 0;
  const tallest = boxes.length ? Math.max(...boxes.map(box => box.height)) : 0;
  const version = footer?.querySelector('.bot-version-subtitle');
  const qr = pop?.querySelector('.mobile-remote-qr svg');
  const popBox = pop?.getBoundingClientRect();
  const viewport = { width: window.innerWidth, height: window.innerHeight };
  return {
    footerSameLine: boxes.length >= 4 && lineSpan <= tallest + 1,
    footerFits: Boolean(footerBox) && kids.every(node => {
      const box = node.getBoundingClientRect();
      return box.left >= footerBox.left - 1 && box.right <= footerBox.right + 1 && box.width > 0;
    }),
    versionClipped: Boolean(version && version.scrollWidth > version.clientWidth + 1),
    buttonTone: button?.querySelector('.bot-remote-dot')?.getAttribute('data-tone') ?? null,
    dotCount: document.querySelectorAll('.bot-remote-dot').length,
    popText: pop?.textContent ?? '',
    popWidth: popBox ? Math.round(popBox.width) : null,
    popInside: Boolean(popBox) && popBox.left >= -0.5 && popBox.top >= -0.5
      && popBox.right <= viewport.width + 0.5 && popBox.bottom <= viewport.height + 0.5,
    popWidthLimit: Boolean(popBox) && popBox.width <= 372.5 && popBox.width <= viewport.width - 24 + 0.5,
    placed: pop?.dataset.placed === 'true',
    qr: Boolean(qr && (qr.querySelector('path')?.getAttribute('d') || '').length > 20),
    qrCrisp: qr?.getAttribute('shape-rendering') === 'crispEdges',
    code: pop?.querySelector('.mobile-remote-code')?.textContent ?? '',
  };
}

test('hidden unfocused Electron captures the mobile remote popover', { timeout: 240_000 }, async (t) => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  await mkdir(output, { recursive: true });
  const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, { width: 1280, height: 900 });
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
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
  const report = { window: [], scenes: {}, englishFooter: null, pageErrors, consoleErrors };

  async function scene(view, theme, file, prepare) {
    await open(view, theme, 'zh-CN');
    await page.locator('.bot-remote-button').click();
    await page.locator('.mobile-remote-popover[data-placed="true"]').waitFor();
    if (view === 'confirm') await page.getByText('482 · 917').waitFor();
    if (view === 'off') await page.getByRole('button', { name: '开启并生成二维码' }).waitFor();
    if (prepare) await prepare();
    await settle();
    const windowState = await blur();
    const metrics = await page.evaluate(measure);
    report.window.push(windowState);
    report.scenes[file] = metrics;
    await page.screenshot({ path: path.join(output, file), animations: 'disabled' });
    assert.deepEqual(windowState, { visible: false, focused: false });
    assert.equal(metrics.footerSameLine, true, JSON.stringify(metrics));
    assert.equal(metrics.footerFits, true, JSON.stringify(metrics));
    assert.equal(metrics.versionClipped, false, JSON.stringify(metrics));
    assert.equal(metrics.placed, true, JSON.stringify(metrics));
    assert.equal(metrics.popInside, true, JSON.stringify(metrics));
    assert.equal(metrics.popWidthLimit, true, JSON.stringify(metrics));
    return metrics;
  }

  const pairPaper = await scene('pair', 'light', '01-remote-pair-paper.png', async () => {
    await page.locator('.mobile-remote-pair-new').click();
    await page.locator('.mobile-remote-qr svg').waitFor();
  });
  const pairDark = await scene('pair', 'dark', '02-remote-pair-obsidian.png', async () => {
    await page.locator('.mobile-remote-pair-new').click();
    await page.locator('.mobile-remote-qr svg').waitFor();
  });
  const confirm = await scene('confirm', 'light', '03-remote-confirm-paper.png');
  const off = await scene('off', 'dark', '04-remote-off-obsidian.png');

  assert.equal(pairPaper.qr, true, JSON.stringify(pairPaper));
  assert.equal(pairPaper.qrCrisp, true, JSON.stringify(pairPaper));
  assert.equal(pairPaper.buttonTone, 'ok', JSON.stringify(pairPaper));
  assert.equal(pairPaper.popText.includes('已配对设备'), true, JSON.stringify(pairPaper));
  assert.equal(pairDark.qr, true, JSON.stringify(pairDark));
  assert.equal(pairDark.buttonTone, 'ok', JSON.stringify(pairDark));
  assert.equal(confirm.code, '482 · 917', JSON.stringify(confirm));
  assert.equal(confirm.buttonTone, 'warn', JSON.stringify(confirm));
  assert.equal(confirm.popText.includes('482 · 917'), true);
  assert.equal(off.dotCount, 0, JSON.stringify(off));
  assert.equal(off.buttonTone, null, JSON.stringify(off));
  assert.equal(off.popText.includes('零网络监听'), true, JSON.stringify(off));

  await open('off', 'light', 'en-US');
  await settle();
  const englishFooter = await page.evaluate(measure);
  report.englishFooter = englishFooter;
  assert.equal(englishFooter.footerSameLine, true, JSON.stringify(englishFooter));
  assert.equal(englishFooter.footerFits, true, JSON.stringify(englishFooter));
  assert.equal(englishFooter.versionClipped, false, JSON.stringify(englishFooter));
  assert.equal(englishFooter.dotCount, 0, JSON.stringify(englishFooter));

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2));
});
