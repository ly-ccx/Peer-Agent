// Hidden, unfocused capture: cat badges follow the live execution engine only.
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
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-engine-cats-'));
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
  { name: 'MiniMax', provider: 'minimax' },
  { name: 'DeepSeek', provider: 'deepseek' },
  { name: 'Codex', runtimeBinding: { kind: 'peer' }, lock: 'codex' },
  { name: 'Claude', runtimeBinding: { kind: 'claude_code' } },
  { name: 'OpenCode', runtimeBinding: { kind: 'acp', acpProductId: 'opencode' } },
  { name: 'Cursor', runtimeBinding: { kind: 'acp', acpProductId: 'cursor' } },
];

const { bots } = seedBotShellHome({ home, scale: { bots: ASSIGNMENTS.length, messages: 0, inboxEvents: 0, memories: 0 } });
assert.equal(bots.length, ASSIGNMENTS.length);
writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 81), { mode: 0o600 });
const llm = createLlmConfigStore({
  configFile: path.join(home, 'llm-providers.json'),
  credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
});
const minimax = llm.addProvider({
  provider: 'anthropic', name: 'MiniMax', channelId: 'minimax-cn', authMethod: 'api_key',
  model: 'MiniMax-M2', apiKey: 'disposable-fixture-key',
});
const deepseek = llm.addProvider({
  provider: 'anthropic', name: 'DeepSeek', channelId: 'deepseek', authMethod: 'api_key',
  model: 'deepseek-chat', apiKey: 'disposable-fixture-key',
});
const providerIds = { minimax: minimax.id, deepseek: deepseek.id };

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

const codex = bots[ASSIGNMENTS.findIndex(item => item.lock === 'codex')];
const indexFile = path.join(home, 'conversations/index.jsonl');
const lockedAt = '2026-12-08T00:00:00.000Z';
const lines = readFileSync(indexFile, 'utf8').trim().split('\n').map(line => {
  const row = JSON.parse(line);
  if (row.id === codex.conversationId) {
    row.lockedRuntime = {
      kind: 'codex', instanceId: 'codex-default', manifestId: 'codex',
      accountScopeFingerprint: 'abc', lockedAt,
    };
  }
  return JSON.stringify(row);
});
writeFileSync(indexFile, lines.join('\n') + '\n');

const settingsPath = path.join(home, 'settings.json');
const settings = JSON.parse(readFileSync(settingsPath, 'utf8'));
writeFileSync(settingsPath, JSON.stringify({
  ...settings,
  appearance: { mode: 'light', palette: 'default', windowMaterial: 'glass' },
  globalBot: { visible: false, pinned: false },
}));
env.PEER_WORKSPACE_ROOT = bots[0].path;

const expect = {
  clean: [bots[0].workspaceId, bots[1].workspaceId],
  engines: [
    { id: bots[2].workspaceId, brand: 'codex' },
    { id: bots[3].workspaceId, brand: 'claude_code' },
    { id: bots[4].workspaceId, brand: 'opencode' },
    { id: bots[5].workspaceId, brand: 'cursor' },
  ],
};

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

  await page.evaluate((pins) => localStorage.setItem('peer.desktop.sidebar.pins.v1', JSON.stringify(pins)), [`bot:${codex.workspaceId}`]);
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator(`#bot-row-${codex.workspaceId}`).click();
  for (const engine of expect.engines) {
    await page.locator(`#bot-row-${engine.id} [data-badge-corner="top-right"]`).waitFor();
  }
  for (const id of expect.clean) await page.locator(`#bot-row-${id}`).waitFor();
  await page.locator('.bot-main-identity [data-badge-corner="top-right"]').waitFor();

  function measure(spec) {
    const read = (root) => {
      if (!root) return null;
      const avatar = root.querySelector('.bot-avatar') ?? root;
      const badges = [...avatar.querySelectorAll('[data-badge-corner="top-right"]')];
      const host = avatar.closest('.ws-pin-portrait, .bot-row-avatar-wrap') ?? avatar.parentElement;
      const dot = host?.querySelector(':scope > .ws-point');
      const badge = badges[0] ? badgeBox(badges[0]) : null;
      const dotBox = dot ? badgeBox(dot) : null;
      return {
        count: badges.length,
        brand: badges[0]?.getAttribute('data-channel-badge') ?? null,
        badge,
        dot: dotBox,
        clearOfDot: !badge || !dotBox || badge.bottom < dotBox.top,
      };
    };
    function badgeBox(node) {
      const rect = node.getBoundingClientRect();
      return { top: rect.top, right: rect.right, bottom: rect.bottom, left: rect.left, width: rect.width };
    }
    const rows = Object.fromEntries(spec.clean.concat(spec.engines.map(item => item.id)).map(id => [id, read(document.querySelector(`#bot-row-${id}`))]));
    const pin = read(document.querySelector('.ws-pins[data-single="true"] .ws-pin-portrait'));
    const header = read(document.querySelector('.bot-main-identity'));
    const nodes = [...document.querySelectorAll('.ws-pins, .bot-row')].slice(0, 8);
    const rects = nodes.map(node => node.getBoundingClientRect());
    const top = Math.min(...rects.map(rect => rect.top));
    const left = Math.min(...rects.map(rect => rect.left));
    const right = Math.max(...rects.map(rect => rect.right));
    const bottom = Math.max(...rects.map(rect => rect.bottom));
    return {
      rows, pin, header,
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
    const measured = await page.evaluate(measure, expect);
    for (const id of expect.clean) {
      assert.equal(measured.rows[id]?.count, 0, `${id} wore a badge ${JSON.stringify(measured.rows[id])}`);
    }
    for (const engine of expect.engines) {
      const row = measured.rows[engine.id];
      assert.equal(row?.count, 1, `${engine.brand} badge count ${JSON.stringify(row)}`);
      assert.equal(row.brand, engine.brand);
      assert.equal(row.clearOfDot, true, `${engine.brand} overlaps the status dot`);
    }
    assert.equal(measured.pin?.count, 1);
    assert.equal(measured.pin.brand, 'codex');
    assert.equal(measured.pin.clearOfDot, true);
    assert.equal(measured.header?.count, 1);
    assert.equal(measured.header.brand, 'codex');
    report.themes[fileTheme] = { rows: measured.rows, pin: measured.pin, header: measured.header };
    const full = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true });
    writeFileSync(path.join(output, fileTheme === 'paper' ? '01-sidebar-paper.png' : '02-sidebar-obsidian.png'), Buffer.from(full.data, 'base64'));
    const closeup = await cdp.send('Page.captureScreenshot', {
      format: 'png', captureBeyondViewport: true, clip: { ...measured.crop, scale: 2 },
    });
    writeFileSync(path.join(output, fileTheme === 'paper' ? '03-closeup-paper.png' : '04-closeup-obsidian.png'), Buffer.from(closeup.data, 'base64'));
  }
  writeFileSync(path.join(output, 'measurements.json'), JSON.stringify(report, null, 2));
  console.log(JSON.stringify({ window: report.window, paper: report.themes.paper }, null, 2));
} finally {
  await app?.close();
}
