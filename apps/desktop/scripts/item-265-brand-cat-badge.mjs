// Hidden, unfocused BotListShell capture for the official brand badges on cat avatars.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

const output = path.resolve(process.argv[2] ?? '');
assert.ok(output, 'Pass the screenshot directory');
mkdirSync(output, { recursive: true });
const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = path.resolve(desktop, '../..');
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-brand-cats-'));
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.join(repo, 'target/debug/peer-native');
const vault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(repo, 'target/debug/examples/vault-fixture');
const home = path.join(root, 'data');
const env = {
  ...process.env,
  PEER_AGENT_HOME: home,
  PEER_AGENT_DATA_DIR: home,
  PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
  PEER_CORE_BINARY_PATH: core,
  PEER_CREDENTIAL_HELPER_PATH: vault,
  PEER_ELECTRON_SHOW_WINDOW: '0',
  CI: 'false',
};
delete env.VITE_DEV_SERVER_URL;
delete env.PEER_CORE_DAEMON;

const ASSIGNMENTS = [
  { name: 'Codex', runtimeBinding: { kind: 'codex' } },
  { name: 'Claude', runtimeBinding: { kind: 'claude_code' } },
  { name: 'OpenCode', runtimeBinding: { kind: 'acp', acpProductId: 'opencode' } },
  { name: 'Cursor', runtimeBinding: { kind: 'acp', acpProductId: 'cursor' } },
  { name: 'DeepSeek', provider: 'deepseek' },
  { name: 'Grok', provider: 'grok' },
];

const { bots } = seedBotShellHome({ home, scale: { bots: ASSIGNMENTS.length, messages: 0, inboxEvents: 0, memories: 0 } });
assert.equal(bots.length, ASSIGNMENTS.length);
writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 81), { mode: 0o600 });
const llm = createLlmConfigStore({
  configFile: path.join(home, 'llm-providers.json'),
  credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
});
const deepseek = llm.addProvider({
  provider: 'anthropic', name: 'DeepSeek', channelId: 'deepseek', authMethod: 'api_key',
  model: 'deepseek-chat', apiKey: 'disposable-fixture-key',
});
const grok = llm.addProvider({
  provider: 'openai', name: 'Grok', model: 'grok-4',
  baseUrl: 'https://api.x.ai/v1', apiKey: 'disposable-fixture-key', wireOverride: 'openai-chat',
});
const providerIds = { deepseek: deepseek.id, grok: grok.id };

for (const [index, assignment] of ASSIGNMENTS.entries()) {
  const file = path.join(home, 'projects', bots[index].workspaceId, 'profile.json');
  const profile = JSON.parse(readFileSync(file, 'utf8'));
  profile.displayName = assignment.name;
  if (assignment.runtimeBinding) profile.runtimeBinding = assignment.runtimeBinding;
  if (assignment.provider) {
    profile.modelPolicy = {
      overrides: { project_agent: { mode: 'fixed', modelProviderId: providerIds[assignment.provider] } },
    };
  }
  writeFileSync(file, JSON.stringify(profile));
}

const settingsPath = path.join(home, 'settings.json');
const settings = JSON.parse(readFileSync(settingsPath, 'utf8'));
writeFileSync(settingsPath, JSON.stringify({
  ...settings,
  appearance: { mode: 'light', palette: 'default', windowMaterial: 'glass' },
  globalBot: { visible: false, pinned: false },
}));
env.PEER_WORKSPACE_ROOT = bots[0].path;

const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json')));
writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
writeFileSync(path.join(root, 'entry.mjs'), `
  import { app } from 'electron';
  app.setPath('home', ${JSON.stringify(root)});
  app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
  await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
`);

const report = { window: null, themes: {}, consoleErrors: [], pageErrors: [] };
let app;
try {
  app = await launchElectronTest({ args: [root], cwd: desktop, env });
  const page = await app.firstWindow();
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', error => { report.pageErrors.push(error.message); });
  const nativeWindow = await app.browserWindow(page);
  report.window = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  assert.deepEqual(report.window, { visible: false, focused: false });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 2, mobile: false });
  await page.waitForFunction(() => innerWidth === 1280 && innerHeight === 800);

  const pinnedId = `bot:${bots[0].workspaceId}`;
  await page.evaluate((pins) => localStorage.setItem('peer.desktop.sidebar.pins.v1', JSON.stringify(pins)), [pinnedId]);
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator(`#bot-row-${bots[1].workspaceId}`).click();
  await page.locator('.bot-main-identity .bot-avatar-channel-badge').waitFor();
  await page.locator('.ws-pins[data-single="true"] .bot-avatar-channel-badge').waitFor();

  function measure() {
    const avatars = [...document.querySelectorAll('.bot-avatar')].flatMap((avatar) => {
      const badge = avatar.querySelector('.bot-avatar-channel-badge');
      if (!badge) return [];
      const avatarRect = avatar.getBoundingClientRect();
      const badgeRect = badge.getBoundingClientRect();
      const host = avatar.closest('.ws-pin-portrait, .bot-row-avatar-wrap');
      const dot = host?.querySelector(':scope > .ws-point');
      const dotRect = dot ? dot.getBoundingClientRect() : null;
      return [{
        brand: badge.getAttribute('data-channel-badge'),
        corner: badge.getAttribute('data-badge-corner'),
        avatar: { top: avatarRect.top, right: avatarRect.right, bottom: avatarRect.bottom, left: avatarRect.left, width: avatarRect.width },
        badge: { top: badgeRect.top, right: badgeRect.right, bottom: badgeRect.bottom, left: badgeRect.left, width: badgeRect.width },
        dot: dotRect ? { top: dotRect.top, bottom: dotRect.bottom, right: dotRect.right } : null,
        topRight: badgeRect.top <= avatarRect.top + 4 && badgeRect.right >= avatarRect.right - 4,
        clearOfDot: !dotRect || badgeRect.bottom < dotRect.top,
      }];
    });
    const pin = document.querySelector('.ws-pins');
    const rows = [...document.querySelectorAll('.bot-row')].slice(0, 6);
    const rects = [pin, ...rows].filter(Boolean).map((node) => node.getBoundingClientRect());
    const top = Math.min(...rects.map((rect) => rect.top));
    const left = Math.min(...rects.map((rect) => rect.left));
    const right = Math.max(...rects.map((rect) => rect.right));
    const bottom = Math.max(...rects.map((rect) => rect.bottom));
    return {
      avatars,
      crop: {
        x: Math.max(0, left - 16),
        y: Math.max(0, top - 16),
        width: Math.min(innerWidth, right + 16) - Math.max(0, left - 16),
        height: Math.min(innerHeight, bottom + 16) - Math.max(0, top - 16),
      },
    };
  }

  for (const [theme, fileTheme] of [['light', 'paper'], ['dark', 'obsidian']]) {
    await page.evaluate((value) => { document.documentElement.dataset.theme = value; }, theme);
    await page.waitForTimeout(250);
    const measured = await page.evaluate(measure);
    assert.ok(measured.avatars.length >= 6, JSON.stringify(measured.avatars));
    assert.ok(measured.avatars.every((item) => item.corner === 'top-right' && item.topRight && item.clearOfDot), JSON.stringify(measured.avatars));
    assert.ok(measured.avatars.some((item) => item.dot && item.avatar.width >= 64), `pinned cat missing ${JSON.stringify(measured.avatars.map((item) => item.avatar.width))}`);
    assert.ok(measured.avatars.some((item) => item.dot && item.avatar.width >= 32 && item.avatar.width <= 44), 'sidebar cat missing');
    const brands = new Set(measured.avatars.map((item) => item.brand));
    for (const brand of ['codex', 'claude_code', 'opencode', 'cursor', 'deepseek', 'grok-build']) {
      assert.ok(brands.has(brand), `missing ${brand} in ${[...brands].join(',')}`);
    }
    report.themes[fileTheme] = measured.avatars;
    const full = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true });
    writeFileSync(path.join(output, fileTheme === 'paper' ? '01-sidebar-cats-paper.png' : '02-sidebar-cats-obsidian.png'), Buffer.from(full.data, 'base64'));
    const closeup = await cdp.send('Page.captureScreenshot', {
      format: 'png', captureBeyondViewport: true, clip: { ...measured.crop, scale: 2 },
    });
    writeFileSync(path.join(output, fileTheme === 'paper' ? '03-closeup-cats-paper.png' : '04-closeup-cats-obsidian.png'), Buffer.from(closeup.data, 'base64'));
  }
  writeFileSync(path.join(output, 'measurements.json'), JSON.stringify(report, null, 2));
  console.log(JSON.stringify({ window: report.window, brands: report.themes.paper.map((item) => ({ brand: item.brand, width: item.avatar.width, topRight: item.topRight, clearOfDot: item.clearOfDot })) }, null, 2));
} finally {
  await app?.close();
}
