// Real Desktop renderer, preload and Core with disposable settings, vault and conversations.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createConversationStore } from '@peer-agent/conversation-store';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { readContrast } from '../../../scripts/release/pre-release-realworld-desktop.mjs';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

assert.ok(process.argv[2], 'Pass an output directory outside the worktree');
const output = path.resolve(process.argv[2]);
mkdirSync(output, { recursive: true });
const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = path.resolve(desktop, '../..');
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-settings-ia-'));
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
const git = (...args) => execFileSync('git', args, { cwd: repo, encoding: 'utf8' }).trim();
const sha256 = data => createHash('sha256').update(data).digest('hex');
const report = {
  commit: git('rev-parse', 'HEAD'), tree: git('rev-parse', 'HEAD^{tree}'), dirty: Boolean(git('status', '--short')),
  coreSha256: sha256(readFileSync(core)), images: {}, geometry: {}, contrast: {}, checks: [], consoleErrors: [], pageErrors: [],
};

let app;
try {
  const { bots, settingsFile } = seedBotShellHome({ home, scale: { bots: 2, messages: 0, inboxEvents: 0, memories: 0 } });
  const settingsPath = settingsFile ?? path.join(home, 'settings.json');
  const settings = JSON.parse(readFileSync(settingsPath));
  writeFileSync(settingsPath, JSON.stringify({
    ...settings, appearance: { mode: 'dark', palette: 'default', windowMaterial: 'glass' },
    gitBranchPrefix: 'PeerAgent/settings-review/',
    systemInstructions: '先给出结论，再说明影响范围与验证结果。',
    memory: { enabled: true, autoCurate: true, learnPreferences: true },
  }));
  env.PEER_WORKSPACE_ROOT = bots[0].path;
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 81), { mode: 0o600 });
  const llm = createLlmConfigStore({
    configFile: path.join(home, 'llm-providers.json'),
    credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
  });
  llm.addProvider({ provider: 'openai', model: 'fixture-review', modelLabel: 'Review model', name: '本机测试服务',
    apiKey: 'disposable-fixture-key', baseUrl: 'http://127.0.0.1:9', wireOverride: 'openai-chat' });

  const conversations = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const archived = conversations.createConversation({ title: '设置中心设计讨论', workspacePath: bots[0].path });
  conversations.appendMessage(archived.id, { role: 'user', content: '记录设置中心设计验收。' });
  conversations.archiveConversation(archived.id);
  const archivedElsewhere = conversations.createConversation({ title: '其他项目归档对话', workspacePath: bots[1].path });
  conversations.archiveConversation(archivedElsewhere.id);
  const history = conversations.createConversation({ title: '未归属的早期设置讨论' });
  conversations.appendMessage(history.id, { role: 'user', content: '从这个历史背景继续。' });

  const vaultDirectory = path.join(home, 'vault');
  mkdirSync(vaultDirectory, { recursive: true });
  writeFileSync(path.join(vaultDirectory, 'GLOBAL_RULES.md'), '改动前请先概述影响范围和验证方案。\n');
  const ruleIds = [];

  const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json')));
  writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
  const entry = path.join(root, 'entry.mjs');
  writeFileSync(entry, `
    import { app } from 'electron';
    app.setPath('home', ${JSON.stringify(root)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  app = await launchElectronTest({ args: [root], cwd: desktop, env });
  assert.equal(await app.evaluate(({ app }) => app.getVersion()), version);
  const page = await app.firstWindow();
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', error => { report.pageErrors.push(error.message); });
  const nativeWindow = await app.browserWindow(page);
  report.window = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  assert.deepEqual(report.window, { visible: false, focused: false });
  await page.emulateMedia({ reducedMotion: 'reduce' });

  const fixturePath = path.join(bots[0].path, 'README.md');
  for (const [index, bot] of bots.entries()) {
    const draft = { botScope: { kind: 'bot', botId: bot.workspaceId },
      decision: index === 0 ? 'allow_always' : 'ask_first',
      capability: index === 0 ? 'local.file.read' : 'local.file.list',
      scopeConstraint: { kind: index === 0 ? 'exact_path' : 'subtree', path: realpathSync(index === 0 ? fixturePath : bots[1].path) } };
    const receipt = await page.evaluate(payload => window.peerAgent.projectAgentWorkspaceRequest('vault.rules.upsert', payload), {
      rule: draft, expectedRevision: 0, operationId: randomUUID(),
    });
    assert.equal(receipt.ok, true, JSON.stringify(receipt));
    ruleIds.push(receipt.rule.id);
  }

  const cdp = await page.context().newCDPSession(page);
  async function resize(width, height, deviceScaleFactor) {
    await cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor, mobile: false });
    await page.waitForFunction(([width, height]) => innerWidth === width && innerHeight === height, [width, height]);
  }
  async function shot(name) {
    const { width: cssWidth, height: cssHeight } = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
    const screenshot = await cdp.send('Page.captureScreenshot', {
      format: 'png', captureBeyondViewport: true,
      clip: { x: 0, y: 0, width: cssWidth, height: cssHeight, scale: 1 },
    });
    const bytes = Buffer.from(screenshot.data, 'base64');
    const width = bytes.readUInt32BE(16);
    const height = bytes.readUInt32BE(20);
    assert.deepEqual([width, height], [2880, 1800]);
    writeFileSync(path.join(output, name), bytes);
    report.images[name] = { width, height, sha256: sha256(bytes) };
  }
  async function select(tab) {
    await page.locator(`[data-settings-section="${tab}"]`).click();
  }

  await resize(960, 600, 3);
  await page.locator('.bot-settings-button').click();
  await select('rules');
  const row = page.locator('#vault-rule-' + ruleIds[0]);
  await row.getByRole('button', { name: '撤销授权' }).waitFor();
  for (const [mode, theme] of [['dark', 'obsidian'], ['light', 'paper']]) {
    await page.evaluate(mode => { document.documentElement.dataset.theme = mode; }, mode);
    const scroll = page.locator('.settings-nav-list');
    await scroll.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await page.locator('.settings-nav-fixed[data-scrolled="true"]').waitFor();
    report.geometry[theme] = await scroll.evaluate(node => {
      const area = node.getBoundingClientRect();
      const safe = document.querySelector('.settings-nav-safe-area');
      const header = document.querySelector('.settings-nav-fixed').getBoundingClientRect();
      const rows = [...node.querySelectorAll('h2, button')].map(el => {
        const range = document.createRange();
        range.selectNodeContents(el);
        return range.getBoundingClientRect();
      }).filter(rect => rect.bottom > area.top && rect.top < area.bottom);
      return { navScrollTop: node.scrollTop, safeHeaderBottom: header.bottom, safeBandHeight: safe.getBoundingClientRect().height,
        firstVisibleUnclippedTop: rows[0]?.top, firstVisibleTop: rows.length ? Math.max(area.top, rows[0].top) : null,
        clipTop: area.top, clipBottom: area.bottom, overflowY: getComputedStyle(node).overflowY,
        dragRegion: getComputedStyle(safe).webkitAppRegion };
    });
    const geometry = report.geometry[theme];
    assert.ok(geometry.navScrollTop > 4);
    assert.equal(geometry.overflowY, 'auto');
    if (process.platform === 'darwin') {
      assert.equal(geometry.safeBandHeight, 42);
      assert.equal(geometry.dragRegion, 'drag');
    }
    assert.ok(geometry.firstVisibleUnclippedTop >= geometry.safeHeaderBottom);
    report.contrast[theme] = await page.locator('.settings-nav h2, .settings-nav-item, .settings-permissions h1, .ws-approval-heading p, .ws-approval-scope, .settings-permissions-guidance p').evaluateAll(readContrast);
    assert.ok(report.contrast[theme].every(entry => entry.ratio >= 4.5), JSON.stringify(report.contrast[theme]));
    await shot(`${theme}-permissions-scrolled.png`);
  }

  const revoke = row.getByRole('button', { name: '撤销授权' });
  const revokedFilter = page.getByRole('switch', { name: '显示已撤销' });
  await revoke.focus();
  await revoke.press('Enter');
  await row.waitFor({ state: 'detached' });
  await page.waitForFunction(() => document.activeElement?.matches('.ws-approval-filter button'));
  await revokedFilter.press('Space');
  await row.getByText('已撤销', { exact: true }).waitFor();
  const ledger = await page.evaluate(() => window.peerAgent.projectAgentWorkspaceRequest('vault.rules.list', { includeRevoked: true }));
  assert.ok(ledger.items.find(item => item.id === ruleIds[0])?.revokedAt);
  report.checks.push('Standing approval revoked via Core, focus restored, revoked row remains in the ledger');

  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await resize(1440, 900, 2);
  await select('instructions');
  const legacy = page.getByRole('region', { name: '旧版全局规则' });
  const memory = page.getByRole('switch', { name: '启用个人长期记忆' });
  await legacy.waitFor();
  await memory.waitFor();
  await resize(1920, 1200, 1.5);
  assert.equal(await page.locator('.settings-user-memory [role="switch"]').evaluateAll(nodes => {
    const paper = document.querySelector('.settings-content').getBoundingClientRect();
    return nodes.length === 3 && nodes.every(node => {
      const bounds = node.getBoundingClientRect();
      return bounds.top >= paper.top && bounds.bottom <= paper.bottom;
    });
  }), true);
  await shot('obsidian-personalization.png');
  await resize(1440, 900, 2);
  await memory.click();
  await page.waitForFunction(() => document.querySelector('.settings-user-memory [role="switch"]')?.getAttribute('aria-checked') === 'false');
  await memory.click();
  await page.waitForFunction(() => document.querySelector('.settings-user-memory [role="switch"]')?.getAttribute('aria-checked') === 'true');
  await legacy.getByRole('button', { name: '编辑规则' }).click();
  await legacy.getByRole('button', { name: '清空草稿' }).click();
  await legacy.getByRole('button', { name: '保存设置', exact: true }).click();
  await legacy.waitFor({ state: 'detached' });
  const rules = await page.evaluate(() => window.peerAgent.projectAgentWorkspaceRequest('vault.global_rules.get', {}));
  assert.equal(rules.content, '');
  assert.equal((await page.evaluate(() => window.peerAgent.getSettings())).systemInstructions, '先给出结论，再说明影响范围与验证结果。');
  report.checks.push('Nonempty legacy rules shown, revision-checked clear hides the editor, preference text preserved and memory switches use persisted receipts');

  await select('runtimes');
  await page.locator('[data-runtime-instance="peer-builtin"] .llm-runtime-status[data-state="ready"]').waitFor();
  await page.getByRole('button', { name: '检测全部', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('.llm-runtime-status[data-state="checking"]'));
  await page.getByRole('button', { name: '添加引擎' }).click();
  const runtimeCatalog = page.getByRole('dialog', { name: 'ACP 扩展目录' });
  assert.equal(await runtimeCatalog.locator('[data-manifest-id]').count(), 11);
  await page.keyboard.press('Escape');
  await runtimeCatalog.waitFor({ state: 'hidden' });
  await shot('obsidian-runtimes-split.png');
  await page.getByRole('button', { name: '查看模型提供商' }).click();
  await page.getByText('本机测试服务', { exact: true }).waitFor();
  assert.equal(await page.locator('.llm-runtime-engines, .llm-runtime-card').count(), 0);
  await shot('obsidian-providers-clean.png');

  await select('general');
  const gitSection = page.locator('#settings-git-branch');
  await gitSection.scrollIntoViewIfNeeded();
  assert.equal(await gitSection.locator('input').inputValue(), 'PeerAgent/settings-review/');
  await shot('obsidian-general-git.png');
  await select('updates');
  await page.locator('.settings-diagnostics-export button').waitFor();
  await shot('obsidian-updates-diag.png');

  await select('archived');
  await page.getByRole('heading', { name: '设置中心设计讨论' }).waitFor();
  await page.getByRole('heading', { name: '其他项目归档对话' }).waitFor();
  await page.getByRole('tab', { name: '历史对话（未归属）' }).click();
  await page.getByRole('button', { name: /未归属的早期设置讨论/ }).click();
  await page.getByText('从这个历史背景继续。', { exact: true }).waitFor();
  await page.getByRole('button', { name: '返回历史列表' }).click();
  await page.getByRole('tab', { name: '已归档会话' }).click();
  await page.getByRole('listitem').filter({ has: page.getByRole('heading', { name: '设置中心设计讨论' }) })
    .getByRole('button', { name: '恢复', exact: true }).click();
  await page.getByRole('heading', { name: '设置中心设计讨论' }).waitFor({ state: 'detached' });
  const restored = await page.evaluate(id => window.peerAgent.conversationsGet({ id }), archived.id);
  assert.equal(restored.meta.archivedAt ?? null, null);
  report.checks.push('Archived chat restored and the unassigned history preview loaded its original message');

  assert.deepEqual(report.consoleErrors, []);
  assert.deepEqual(report.pageErrors, []);
  report.ok = true;
} catch (error) {
  report.error = error.stack;
  throw error;
} finally {
  writeFileSync(path.join(output, 'receipt.json'), JSON.stringify(report, null, 2) + '\n');
  await app?.close();
  try { execFileSync(core, ['core', 'stop'], { env, timeout: 8000, stdio: 'ignore' }); } catch { /* Isolated Core may already be stopped. */ }
  rmSync(root, { recursive: true, force: true });
}
