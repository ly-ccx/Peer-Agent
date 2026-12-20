import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import test from 'node:test';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.resolve(desktop, '../../target/debug/peer-native');
const credentialHelper = path.resolve(desktop, '../../target/debug/peer-credential-helper');
const assets = path.join(desktop, 'dist/assets');
const capture = process.env.PEER_SHELL_RETIREMENT_SCREENSHOTS;
const size = { width: 1440, height: 900 };
const hash = bytes => createHash('sha256').update(bytes).digest('hex');

test('retired shell preferences open the production Bot shell in both themes and survive unrelated saves', {
  skip: (!existsSync(core) || !existsSync(assets)) && 'Build Peer Core and the production Desktop renderer first',
  timeout: 120_000,
}, async t => {
  assert.ok(!readdirSync(assets).some(file => /ClassicShellLayout|classic-shell/.test(file)));
  if (capture) mkdirSync(capture, { recursive: true });
  const sandbox = mkdtempSync(path.join(tmpdir(), 'peer-shell-retirement-'));
  t.after(() => rmSync(sandbox, { recursive: true, force: true }));
  const entry = path.join(sandbox, 'entry.mjs');
  const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json')));
  writeFileSync(path.join(sandbox, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
  const report = { commit: revision('HEAD'), tree: revision('HEAD^{tree}'), coreSha256: hash(readFileSync(core)), themes: {} };

  for (const [mode, theme] of [['light', 'paper'], ['dark', 'obsidian']]) {
    const root = path.join(sandbox, theme);
    const home = path.join(root, 'data');
    const { bots } = seedBotShellHome({ home, scale: { bots: 3, messages: 0, inboxEvents: 0, memories: 0 } });
    for (const [index, bot] of bots.entries()) {
      const profileFile = path.join(home, 'projects', bot.workspaceId, 'profile.json');
      const profile = JSON.parse(readFileSync(profileFile));
      const names = ['项目助手', '代码助手', '文档助手'];
      const colors = ['#475569', '#0891b2', '#d97706'];
      const avatar = { kind: 'generated', shape: 'circle', color: colors[index], variant: 0 };
      writeFileSync(profileFile, JSON.stringify({ ...profile, displayName: names[index], avatar }));
    }
    const createdAt = new Date().toISOString();
    writeBotShellHistory(home, bots[0].conversationId, [
      { id: 'seed-user', kind: 'user_input', role: 'user', content: '整理项目交接需要的资料。', createdAt },
      { id: 'seed-reply', kind: 'agent_reply', role: 'assistant', createdAt,
        content: '交接资料按三部分整理：项目说明、当前进度和后续安排。\n\n- 项目说明记录入口和使用方式。\n- 当前进度列出已完成的工作和待确认事项。\n- 后续安排注明负责人和下一次更新。' },
    ]);
    const configFile = path.join(home, 'settings.json');
    const settings = {
      ...JSON.parse(readFileSync(configFile)),
      shellMode: 'classic',
      projectAgent: { shell: 'classic', shellIntroPending: true, shellIntroDismissed: false, concurrency: 2 },
      appearance: { mode, palette: 'default', windowMaterial: 'glass' },
      systemInstructions: 'Keep the fixture instruction.',
      shortcuts: { sendMessage: 'mod-enter' },
    };
    const original = JSON.stringify(settings, null, 2);
    writeFileSync(configFile, original);
    const chromium = path.join(root, 'chromium');
    mkdirSync(chromium);
    writeFileSync(entry, `
      import { app } from 'electron';
      process.env.CI = 'false';
      process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
      app.setPath('home', ${JSON.stringify(root)});
      app.setPath('userData', ${JSON.stringify(chromium)});
      await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
    `);
    const env = {
      ...process.env,
      PEER_AGENT_HOME: home,
      PEER_AGENT_DATA_DIR: home,
      PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
      PEER_WORKSPACE_ROOT: bots[0].path,
      PEER_CORE_DAEMON: '0',
      PEER_CORE_BINARY_PATH: core,
    };
    for (const key of ['VITE_DEV_SERVER_URL', 'ELECTRON_RUN_AS_NODE', 'PEER_CREDENTIAL_HELPER_PATH', 'PEER_CORE_ENGINE', 'PEER_CORE_CLASSIC']) {
      delete env[key];
    }
    if (existsSync(credentialHelper)) env.PEER_CREDENTIAL_HELPER_PATH = credentialHelper;
    const app = await launchElectronTest({ args: [sandbox], cwd: desktop, env });
    const consoleErrors = [];
    const pageErrors = [];
    const missingCss = [];
    const shots = {};
    try {
      assert.equal(await app.evaluate(({ app }) => app.getVersion()), version);
      const page = await app.firstWindow();
      page.setDefaultTimeout(12000);
      page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
      page.on('pageerror', error => pageErrors.push(error.message));
      page.on('response', response => {
        if (response.request().resourceType() === 'stylesheet' && response.status() >= 400) {
          missingCss.push({ url: response.url(), status: response.status() });
        }
      });
      page.on('requestfailed', request => {
        if (request.resourceType() === 'stylesheet') missingCss.push({ url: request.url(), error: request.failure()?.errorText });
      });
      const usingProductionRenderer = () => /\/dist\/index\.html$/.test(new URL(page.url()).pathname);
      assert.ok(usingProductionRenderer(), page.url());
      await assertHidden(app);
      const window = await app.browserWindow(page);
      await window.evaluate((win, viewport) => win.setContentSize(viewport.width, viewport.height), size);
      await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: mode });
      const client = await page.context().newCDPSession(page);
      await client.send('Emulation.setDeviceMetricsOverride', { ...size, deviceScaleFactor: 2, mobile: false });
      await page.locator('.bot-shell').waitFor();
      await page.evaluate(() => localStorage.setItem('shellMode', 'classic'));
      await page.reload();
      await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
      await page.locator('.bot-shell').waitFor();
      assert.equal(await page.evaluate(() => localStorage.getItem('shellMode')), 'classic');
      const catalog = await page.evaluate(() => window.peerAgent.projectAgentList());
      assert.equal(catalog.ok, true, JSON.stringify(catalog));
      for (const bot of bots) assert.ok(catalog.items.some(item => item.workspaceId === bot.workspaceId));
      assert.equal(await page.locator('.classic-shell-root, .app-sidebar, .bot-upgrade-banner').count(), 0);
      assert.equal(readFileSync(configFile, 'utf8'), original);
      await page.keyboard.press(process.platform === 'darwin' ? 'Meta+k' : 'Control+k');
      const search = page.locator('.conversation-search-input');
      await search.fill('项目助手');
      const hit = page.locator('.conversation-search-item').filter({ hasText: '项目助手' });
      await hit.first().waitFor();
      await search.press('Enter');
      await search.waitFor({ state: 'detached' });
      await page.locator('.bot-thread').getByText('交接资料按三部分整理', { exact: false }).waitFor();

      const geometry = await page.locator('.bot-shell').evaluate(shell => {
        const active = shell.querySelector('.bot-row.is-open');
        const main = shell.querySelector('.bot-main');
        const rowBox = active.getBoundingClientRect();
        return {
          gutters: [rowBox.left - shell.getBoundingClientRect().left, main.getBoundingClientRect().left - rowBox.right],
          selectedAvatarTilt: active.querySelector('.bot-avatar-portrait g[transform*="rotate(19"]')?.getAttribute('transform'),
          paperRadius: getComputedStyle(main).borderRadius,
        };
      });
      assert.ok(geometry.gutters.every(gap => Math.abs(gap - 10) <= 1), JSON.stringify(geometry));
      assert.match(geometry.selectedAvatarTilt, /rotate\(19 /);
      assert.notEqual(geometry.paperRadius, '0px');
      const collapse = page.locator('.bot-sidebar-utilbar > button').first();
      await collapse.click();
      const rail = page.locator('.bot-collapsed-chrome-bar');
      await rail.waitFor();
      geometry.collapsedRail = await rail.evaluate(node => node.getBoundingClientRect().height);
      assert.equal(geometry.collapsedRail, 38);
      await rail.locator(':scope > button').first().click();
      await collapse.waitFor();
      shots.shell = await snapshot(page, theme + '-bot-shell', capture);
      const settingsButton = page.locator('.bot-settings-button');
      await settingsButton.click();
      const nav = page.locator('.settings-nav');
      assert.equal(await nav.getByRole('button', { name: '开发者', exact: true }).count(), 0);
      assert.equal(await page.getByRole('button', { name: '界面', exact: true }).count(), 0);
      await nav.getByRole('button', { name: '通用', exact: true }).click();
      const settingsPanel = page.locator('.settings-content');
      await settingsPanel.getByRole('radiogroup', { name: '主题模式' }).waitFor();
      shots.settings = await snapshot(page, theme + '-settings', capture);
      await nav.getByRole('button', { name: '设置', exact: true }).click();
      await page.waitForFunction(() => document.activeElement?.classList.contains('bot-settings-button'));
      const styleSheets = await page.evaluate(() => Array.from(document.styleSheets, sheet => sheet.href).filter(Boolean));
      assert.ok(styleSheets.some(url => /\/dist\/assets\/index-.+\.css$/.test(url)), JSON.stringify(styleSheets));
      assert.ok(styleSheets.some(url => /\/dist\/assets\/SettingsPage-.+\.css$/.test(url)), JSON.stringify(styleSheets));
      assert.ok(styleSheets.every(url => !/ClassicShellLayout|classic-shell/.test(url)));
      assert.deepEqual(consoleErrors, []);
      assert.deepEqual(pageErrors, []);
      assert.deepEqual(missingCss, []);
      await assertHidden(app);

      await page.evaluate(() => window.peerAgent.updateSettings({ replyLanguage: 'zh-CN' }));
      assert.deepEqual(JSON.parse(readFileSync(configFile, 'utf8')), { ...settings, replyLanguage: 'zh-CN' });
      report.themes[theme] = { ...geometry, shots, consoleErrors, pageErrors, missingCss,
        styleSheets: styleSheets.map(url => path.basename(new URL(url).pathname)),
        legacySettingsReadOnly: true, unrelatedSavePreserved: true, hiddenAndUnfocused: true };
    } finally {
      await app.close();
    }
  }
  if (capture) writeFileSync(path.join(capture, 'receipt.json'), JSON.stringify(report, null, 2) + '\n');
});

function revision(ref) {
  return execFileSync('git', ['rev-parse', ref], { cwd: desktop, encoding: 'utf8' }).trim();
}

async function assertHidden(app) {
  assert.equal(await app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows().every(win => !win.isVisible() && !win.isFocused())), true);
}

async function snapshot(page, name, output) {
  const buffer = await page.screenshot({ animations: 'disabled' });
  const width = buffer.readUInt32BE(16);
  const height = buffer.readUInt32BE(20);
  assert.deepEqual([width, height], [size.width * 2, size.height * 2]);
  const file = name + '.png';
  if (output) writeFileSync(path.join(output, file), buffer);
  return { file, width, height, sha256: hash(buffer) };
}
