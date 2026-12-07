// Captures the settings from the actual Desktop, preload and isolated Core.
// The live bar has no production activity feed on this baseline and uses an injected activity.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build, preview } from 'vite';
import { readContrast } from '../../../scripts/release/pre-release-realworld-desktop.mjs';
import { launchElectronTest } from './electron-test-launch.mjs';
import { openCraftFixture } from './craft-electron-fixture.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';
import { installSecurityFixtureApi, securityFixture } from './security-connectivity-fixture.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = path.resolve(desktop, '../..');
const git = (...args) => execFileSync('git', args, { cwd: repo, encoding: 'utf8' }).trim();
const hash = value => createHash('sha256').update(value).digest('hex');
const themes = [['dark', 'obsidian'], ['light', 'paper']];
const report = {
  commit: git('rev-parse', 'HEAD'), tree: git('rev-parse', 'HEAD^{tree}'), dirty: Boolean(git('status', '--short')),
  captures: {}, checks: [], consoleErrors: [], pageErrors: [],
  factSources: {
    settings: 'Isolated production Desktop, preload and Core',
    activeStopBar: 'Production Bot shell with a test-injected active session and the real Electron/Core Stop RPC',
    deviceConfirmationAndRevocation: 'Renderer integration with test-injected RPC receipts',
  },
};
const output = path.resolve(process.argv[2] ?? assert.fail('Pass an output directory outside the worktree.'));
assert.ok(path.relative(repo, output).startsWith('..'), 'Screenshots contain a one-use test pairing credential.');
mkdirSync(output, { recursive: true, mode: 0o700 });
process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
process.env.CI = 'false';

async function prepareWindow(app, page, phase) {
  page.setDefaultTimeout(15_000);
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push({ phase, text: message.text() }); });
  page.on('pageerror', error => { report.pageErrors.push({ phase, message: error.message }); });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const nativeWindow = await app.browserWindow(page);
  const windowState = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  assert.deepEqual(windowState, { visible: false, focused: false });
  return nativeWindow;
}

function samplePixels(url) {
  return (async () => {
    const bitmap = new Image();
    bitmap.src = url;
    await bitmap.decode();
    const canvas = document.createElement('canvas');
    canvas.width = 96;
    canvas.height = 60;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    const rgba = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    const colors = new Set();
    let nonBlack = 0;
    for (let index = 0; index < rgba.length; index += 4) {
      if (rgba[index] > 10 || rgba[index + 1] > 10 || rgba[index + 2] > 10) nonBlack++;
      colors.add(`${rgba[index]},${rgba[index + 1]},${rgba[index + 2]}`);
    }
    return { sampleCount: rgba.length / 4, nonBlack, distinctColors: colors.size };
  })();
}

async function focusEvidence(locator) {
  return locator.evaluate(element => {
    element.focus({ preventScroll: true });
    const style = getComputedStyle(element);
    const canvas = document.createElement('canvas');
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = style.outlineColor;
    ctx.fillRect(0, 0, 1, 1);
    const channels = Array.from(ctx.getImageData(0, 0, 1, 1).data).slice(0, 3);
    const focus = { focusVisible: element.matches(':focus-visible'), outline: style.outlineStyle,
      width: style.outlineWidth, color: style.outlineColor, channels, boxShadow: style.boxShadow };
    element.blur();
    return focus;
  });
}

async function capture(page, nativeWindow, name, text, focus) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1920, height: 1200, deviceScaleFactor: 1.5, mobile: false });
  await page.waitForFunction(() => innerWidth === 1920 && innerHeight === 1200);
  await page.keyboard.press('Tab');
  const ring = await focusEvidence(page.locator(focus).first());
  assert.ok(ring.focusVisible && ring.outline === 'solid' && parseFloat(ring.width) > 0, JSON.stringify(ring));
  assert.ok(Math.max(...ring.channels) - Math.min(...ring.channels) <= 8 && ring.boxShadow === 'none', JSON.stringify(ring));
  const contrast = await page.locator(text).evaluateAll(readContrast);
  assert.ok(contrast.length && contrast.every(row => row.ratio >= 4.5), JSON.stringify(contrast));

  const screenshot = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true,
    clip: { x: 0, y: 0, width: 1920, height: 1200, scale: 1 } });
  const qr = page.locator('.security-qr');
  const qrBounds = await qr.count() ? await qr.boundingBox() : null;
  const pixelBounds = qrBounds ? Object.fromEntries(Object.entries(qrBounds).map(([key, value]) => [key, Math.floor(value * 1.5)])) : undefined;
  await cdp.detach();
  const bytes = Buffer.from(screenshot.data, 'base64');
  const width = bytes.readUInt32BE(16);
  const height = bytes.readUInt32BE(20);
  assert.deepEqual([width, height], [2880, 1800]);
  const pixels = await page.evaluate(samplePixels, `data:image/png;base64,${screenshot.data}`);
  assert.ok(pixels.nonBlack > pixels.sampleCount / 2 && pixels.distinctColors >= 24, JSON.stringify(pixels));
  const windowState = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  assert.deepEqual(windowState, { visible: false, focused: false });
  writeFileSync(path.join(output, name), bytes, { mode: 0o600 });
  report.captures[name] = { width, height, sha256: hash(bytes), pixels, focus: ring,
    minimumContrast: Math.min(...contrast.map(row => row.ratio)), contrast, window: windowState, qr: pixelBounds };
}

const text = '.security-page :is(h1, h2, h3, p, kbd, .security-status, .security-secondary, button:not(:disabled))';
const selectSettings = (page, tab) => page.locator(`[data-settings-section="${tab}"]`).click();

async function buildActivityRenderer(root) {
  const configFile = path.join(desktop, 'vite.config.ts');
  const outDir = path.join(root, 'activity-renderer');
  const options = { root: desktop, configFile, logLevel: 'silent', build: { outDir } };
  await build({ ...options, plugins: [{
    name: 'security-connectivity-activity-fixture',
    enforce: 'pre',
    transform(source, id) {
      if (id !== path.join(desktop, 'renderer/src/main.tsx')) return;
      assert.ok(source.includes('<App />'));
      return source.replace('<App />', '<ActivityFixture><App /></ActivityFixture>').concat(`
        import { ComputerUseActivityContext } from './components/computer-use/ComputerUseEmergencyStop';
        function ActivityFixture({ children }) {
          const [value, setValue] = React.useState(null);
          React.useEffect(() => {
            window.setPeerActivityFixture = setValue;
            return () => { delete window.setPeerActivityFixture; };
          }, []);
          return <ComputerUseActivityContext.Provider value={value}>{children}</ComputerUseActivityContext.Provider>;
        }
      `);
    },
  }] });
  return preview({ ...options, preview: { host: '127.0.0.1', port: 0, strictPort: true } });
}

async function runRealDesktop(injectActivity = false) {
  const root = mkdtempSync(path.join(os.tmpdir(), 'peer-security-connectivity-'));
  const core = process.env.PEER_SMOKE_CORE_PATH ?? path.join(repo, 'target/debug/peer-native');
  const vault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(repo, 'target/debug/examples/vault-fixture');
  const home = path.join(root, 'data');
  let app, page, fixtureServer;
  try {
    report.coreSha256 = hash(readFileSync(core));
    const { bots } = seedBotShellHome({ home, scale: { bots: 2, messages: 2, inboxEvents: 0, memories: 0 } });
    if (injectActivity) {
      const id = bots[0].conversationId;
      const at = new Date().toISOString();
      writeBotShellHistory(home, id, [
        { id: 'activity-request', role: 'user', kind: 'user_input', content: '请在 Figma 中打开设置设计稿，先查看权限部分。', createdAt: at },
        { id: 'activity-reply', role: 'assistant', kind: 'agent_reply', content: '我会先查看当前窗口，再整理设置页的显示状态。', createdAt: at },
      ]);
      const index = path.join(home, 'conversations', 'index.jsonl');
      const rows = readFileSync(index, 'utf8').trim().split('\n').map(line => {
        const row = JSON.parse(line);
        if (row.id === id) {
          row.lockedRuntime = { kind: 'peer', instanceId: 'peer-builtin', manifestId: 'peer',
            accountScopeFingerprint: hash(JSON.stringify(['peer-builtin'])), lockedAt: at };
        }
        return JSON.stringify(row);
      });
      writeFileSync(index, rows.join('\n') + '\n');
    }
    const settingsPath = path.join(home, 'settings.json');
    const settings = JSON.parse(readFileSync(settingsPath));
    writeFileSync(settingsPath, JSON.stringify({ ...settings, appearance: { mode: 'dark', palette: 'default', windowMaterial: 'glass' } }));
    writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
    writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 81), { mode: 0o600 });
    const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json')));
    writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name, version, type: 'module', main: 'entry.mjs' }));
    writeFileSync(path.join(root, 'entry.mjs'), `
      import { app } from 'electron';
      app.setPath('home', ${JSON.stringify(root)});
      app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
      await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
    `);
    const env = { ...process.env, HOME: root, PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home,
      PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1', PEER_CORE_BINARY_PATH: core, PEER_CREDENTIAL_HELPER_PATH: vault, PEER_WORKSPACE_ROOT: bots[0].path };
    delete env.VITE_DEV_SERVER_URL;
    delete env.PEER_CORE_DAEMON;
    if (injectActivity) {
      fixtureServer = await buildActivityRenderer(root);
      const { port } = fixtureServer.httpServer.address();
      env.VITE_DEV_SERVER_URL = `http://127.0.0.1:${port}`;
    }
    app = await launchElectronTest({ args: [root], cwd: desktop, env });
    page = await app.firstWindow();
    const nativeWindow = await prepareWindow(app, page, injectActivity ? 'desktop-activity' : 'desktop');
    assert.equal(await page.locator('.cu-live-bar').count(), 0);
    if (injectActivity) {
      await page.locator(`.bot-row[id="bot-row-${bots[0].workspaceId}"]`).click();
      await page.locator('.bot-main-head .bot-main-title').waitFor();
      await page.waitForFunction(() => typeof window.setPeerActivityFixture === 'function');
      for (const [theme, name] of themes) {
        await page.evaluate(({ theme, conversationId, id }) => {
          document.documentElement.dataset.theme = theme;
          window.setPeerActivityFixture({ id, conversationId, windowLabel: 'Figma · peer-ui.fig',
            startedAtMs: Date.now() - 18_000, foregroundLeaseHeld: true, hotkeyRegistered: true });
        }, { theme, conversationId: bots[0].conversationId, id: name });
        const stop = page.getByRole('button', { name: '立即停止' });
        await stop.waitFor();
        assert.equal(await page.locator('.bot-main-head + .cu-live-bar').count(), 1);
        await capture(page, nativeWindow, `${name}-cu-live-emergency-stop-bar.png`, '.cu-live-bar :is(strong, .cu-live-detail, button, kbd)', '.cu-live-bar button');
        await stop.click();
        await page.getByText(/^已急停 · 确认停稳用时/).waitFor();
        await page.locator('.cu-live-bar').waitFor({ state: 'detached' });
      }
      report.checks.push('Production Bot chat: test-injected activity mounts under its own header, the stop button reaches real Core, and idle has no bar');
      return;
    }
    await page.locator('.bot-settings-button').click();
    await selectSettings(page, 'rules');

    const computer = page.getByRole('switch', { name: '启用电脑操控' });
    await page.getByText('本机操控助手尚未就绪', { exact: false }).waitFor();
    assert.equal(await computer.getAttribute('aria-checked'), 'false');
    assert.equal(await computer.isDisabled(), true);
    const facts = await page.evaluate(async () => {
      const api = window.peerAgent;
      return { policy: await api.computerUse.policy.get(), hotkey: await api.computerUseHotkeyStatus(),
        sandbox: await api.sandboxStatus(), hooks: await api.sandboxHooksList() };
    });
    assert.equal(facts.policy.policy.enabled, false);
    assert.deepEqual(facts.policy.helper.preflight, { accessibility: 'unknown', screen_capture: 'unknown' });
    assert.equal(facts.hotkey, await app.evaluate(({ globalShortcut }) => globalShortcut.isRegistered('CommandOrControl+Shift+.')));
    assert.equal(facts.sandbox.claudeShell.enabled, false);
    assert.equal(facts.sandbox.claudeShell.checks.egress.verified, false);
    await page.getByText('默认零出站 · 出口绑定未验证', { exact: true }).waitFor();
    await page.getByText(/^(受限隔离|隔离不可用)/).waitFor();
    assert.equal(facts.hooks.layers[0].rules.length, 6);
    report.realSettingsFacts = { helper: facts.policy.helper, hotkeyRegistered: facts.hotkey,
      isolation: facts.sandbox.probe.availability, shellEnabled: facts.sandbox.claudeShell.enabled,
      egressVerified: facts.sandbox.claudeShell.checks.egress.verified };
    const enableDenied = await page.evaluate(({ revision, policy }) => window.peerAgent.computerUse.policy.update({
      expectedRevision: revision, policy: { ...policy, enabled: true },
    }), facts.policy);
    assert.deepEqual(enableDenied, { ok: false, code: 'COMPUTER_USE_NOT_READY' });
    await page.getByRole('button', { name: '检查权限' }).click();
    await page.getByText('未能检查系统权限。', { exact: true }).waitFor();
    await selectSettings(page, 'remote');
    await selectSettings(page, 'rules');
    for (const [bundle, label] of [['com.figma.Desktop', 'Figma'], ['com.apple.Preview', '预览']]) {
      await page.getByRole('button', { name: '添加应用' }).click();
      await page.getByLabel('应用标识').fill(bundle);
      await page.getByLabel('显示名称').fill(label);
      await page.getByLabel('应用可执行文件').setInputFiles({ name: 'synthetic-executable', mimeType: 'application/octet-stream', buffer: Buffer.from(bundle) });
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await page.getByRole('button', { name: `移除 ${label}` }).waitFor().catch(async error => {
        report.permissionFailure = await page.locator('.security-page').innerText();
        report.permissionEnvironment = await page.evaluate(() => ({ secure: isSecureContext, digest: typeof crypto.subtle?.digest,
          form: document.querySelector('.security-editor') ? [...new FormData(document.querySelector('.security-editor'))].map(([key, value]) => [key, typeof value === 'string' ? value : { size: value.size, name: value.name }]) : null }));
        throw error;
      });
    }
    await page.getByText('默认零出站 · 出口绑定未验证', { exact: true }).waitFor();
    for (const [theme, name] of themes) {
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
      await capture(page, nativeWindow, `${name}-settings-security-cu-sandbox.png`, text, '.security-page button[data-variant="quiet"]');
    }
    const overwritten = await page.evaluate(async () => {
      const api = window.peerAgent.computerUse;
      const state = await api.policy.get();
      return api.policy.update({ expectedRevision: state.revision, policy: state.policy });
    });
    assert.equal(overwritten.ok, true);
    const remove = page.getByRole('button', { name: '移除 Figma' });
    await remove.click();
    await page.getByText('设置已在别处更新。已重新读取，请确认后重试。').waitFor();
    await remove.click();
    await remove.waitFor({ state: 'detached' });
    report.checks.push('Real Core: default off, enable gate, hand-triggered permission check, whitelist create and CAS conflict recovery, read-only sandbox diagnostics');

    await selectSettings(page, 'remote');
    const remote = page.getByRole('switch', { name: '允许手机 App 连接本机' });
    await page.getByText('关闭时本机零外部端口 · 零局域网广播').waitFor();
    assert.equal(await remote.getAttribute('aria-checked'), 'false');
    assert.equal(await page.locator('.security-qr').count(), 0);
    const initial = await page.evaluate(() => window.peerAgent.remoteAccessStatus());
    assert.equal(initial.enabled, false);
    assert.deepEqual([initial.lanListener, initial.directListener, initial.lanAdvertising], [null, null, false]);
    await remote.click();
    await page.getByRole('button', { name: '生成二维码' }).click();
    await page.getByRole('img', { name: '手机端配对二维码' }).waitFor();
    assert.equal(await page.locator('.security-fingerprint').count(), 0);
    for (const [theme, name] of themes) {
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
      await capture(page, nativeWindow, `${name}-settings-remote-access-qr.png`, text, '.security-pairing button');
    }
    const qrPath = page.locator('.security-qr path');
    const previous = await qrPath.getAttribute('d');
    await page.getByRole('button', { name: '刷新二维码' }).click();
    await page.waitForFunction(old => document.querySelector('.security-qr path')?.getAttribute('d') !== old, previous);
    await remote.click();
    await page.getByText('关闭时本机零外部端口 · 零局域网广播').waitFor();
    assert.equal(await page.locator('.security-qr').count(), 0);
    report.checks.push('Real Core: remote access defaults to zero listeners and zero LAN advertising, real LAN pairing URI rendered, QR removed after disable');
  } finally {
    try {
      await page?.evaluate(async () => {
        const api = window.peerAgent;
        const current = await api.remoteAccessStatus();
        if (current.ok && current.enabled) await api.remoteAccessSetConfig({ enabled: false, expectedRevision: current.revision });
      });
    } catch { /* Cleanup is also bounded by shutting down this isolated host. */ }
    await app?.close();
    if (fixtureServer) await new Promise((resolve, reject) => fixtureServer.httpServer.close(error => error ? reject(error) : resolve()));
    rmSync(root, { recursive: true, force: true });
  }
}

async function runInjectedFixture() {
  const cleanup = [];
  try {
    const { app, page, open } = await openCraftFixture({ after: action => cleanup.unshift(action) },
      securityFixture, installSecurityFixtureApi, { width: 1440, height: 900 });
    await prepareWindow(app, page, 'fixture');
    await open('live', 'dark');
    const stop = page.getByRole('button', { name: '立即停止' });
    await stop.waitFor();
    await stop.click();
    await page.getByText('无法确认急停结果，请重试。').waitFor();
    await stop.click();
    await page.getByText('已禁止新操作，尚未确认停稳。').waitFor();
    await stop.click();
    await page.getByText('已急停 · 确认停稳用时 13.76 毫秒').waitFor();
    await page.locator('.cu-live-bar').waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => window.fixture.stops), 3);
    await open('permissions', 'light', 'en-US');
    const check = page.getByRole('button', { name: 'Check permissions' });
    await check.waitFor();
    await page.getByText('Accessibility · Unchecked · Screen recording · Unchecked').waitFor();
    assert.equal(await page.evaluate(() => window.fixture.preflights), 0);
    await check.press('Enter');
    await page.getByText('Accessibility · Granted · Screen recording · Not granted').waitFor();
    assert.equal(await page.evaluate(() => window.fixture.preflights), 1);

    await open('remote', 'light', 'en-US');
    await page.getByText('Test phone').waitFor();
    assert.equal(await page.locator('.security-fingerprint').count(), 0);
    await page.evaluate(() => { window.fixture.shortExpiry = true; });
    await page.getByRole('button', { name: 'Generate QR code' }).click();
    await page.getByRole('img', { name: 'Mobile pairing QR code' }).waitFor();
    await page.getByText('QR code expired', { exact: true }).waitFor();
    assert.equal(await page.locator('.security-qr').count(), 0);
    await page.evaluate(() => { window.fixture.shortExpiry = false; });
    await page.getByRole('button', { name: 'Refresh QR code' }).click();
    await page.getByRole('img', { name: 'Mobile pairing QR code' }).waitFor();
    await page.evaluate(() => { window.fixture.scanned = true; });
    await page.getByText('482 · 917', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Confirm codes match' }).click();
    assert.deepEqual(await page.evaluate(() => window.fixture.confirmations), [{ confirmationId: 'test-confirmation', fingerprint: '482917' }]);
    await page.getByRole('button', { name: 'Revoke access for Test phone' }).click();
    await page.getByText('No paired devices yet.', { exact: true }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.fixture.revocations), [{ deviceId: 'test-device' }]);
    report.checks.push('Injected Stop receipts: RPC failure, pending cleanup, confirmed receipt and return to idle');
    report.checks.push('Injected remote and permission facts: QR expiry, handshake fingerprint, explicit confirmation, revocation, long-lived settings never trigger TCC, and English UI');
  } finally {
    for (const restore of cleanup) await restore();
  }
}

try {
  await runRealDesktop();
  await runRealDesktop(true);
  await runInjectedFixture();
  assert.equal(Object.keys(report.captures).length, 6);
  if (process.platform === 'darwin') {
    execFileSync('swift', [fileURLToPath(new URL('./security-connectivity-qr-check.swift', import.meta.url)),
      ...themes.flatMap(([, theme]) => {
        const name = `${theme}-settings-remote-access-qr.png`;
        const { x, y, width, height } = report.captures[name].qr;
        return [path.join(output, name), [x, y, width, height].join(',')];
      })]);
    report.checks.push('macOS Vision decoded the same peer://pair/ URI from both real screenshot QR codes');
  }
  assert.deepEqual(report.consoleErrors, []);
  assert.deepEqual(report.pageErrors, []);
  console.log(`Security and connectivity verified. Receipt: ${path.join(output, 'receipt.json')}`);
} catch (error) {
  report.failure = String(error);
  throw error;
} finally {
  writeFileSync(path.join(output, 'receipt.json'), JSON.stringify(report, null, 2) + '\n', { mode: 0o600 });
}
