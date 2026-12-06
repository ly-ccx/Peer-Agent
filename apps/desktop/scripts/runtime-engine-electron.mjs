// Production renderer, sandboxed preload, and native daemon. Only the protocol
// failure and pool-lifecycle fixtures substitute a CLI executable.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';
import { closeDesktop, readContrast } from '../../../scripts/release/pre-release-realworld-desktop.mjs';

const source = fileURLToPath(new URL('../../../', import.meta.url));
const desktop = path.join(source, 'apps/desktop');
const core = path.resolve(process.env.PEER_SMOKE_CORE_PATH ?? path.join(source, 'target/debug/peer-native'));
const vault = path.resolve(process.env.PEER_CREDENTIAL_HELPER_PATH ?? path.join(source, 'target/debug/examples/vault-fixture'));
const output = path.resolve(process.argv[2] ?? await mkdtemp(path.join(os.tmpdir(), 'peer-engine-evidence-')));
const finderPath = '/usr/bin:/bin:/usr/sbin:/sbin';
const realBinaries = {
  codex: process.env.PEER_REAL_CODEX_PATH,
  opencode: process.env.PEER_REAL_OPENCODE_PATH,
};
if (realBinaries.codex || realBinaries.opencode) assert.ok(realBinaries.codex && realBinaries.opencode);
const git = (...args) => execFileSync('git', args, { cwd: source, encoding: 'utf8' }).trim();
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const report = {
  commit: git('rev-parse', 'HEAD'), tree: git('rev-parse', 'HEAD^{tree}'), dirty: Boolean(git('status', '--short')),
  coreSha256: sha256(await readFile(core)), finderPath, images: {}, contrast: {}, geometry: {},
  probes: {}, checks: [], consoleErrors: [], pageErrors: [],
};
await mkdir(output, { recursive: true });

async function fixture(test) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'peer-runtime-center-'));
  const home = path.join(root, 'home');
  const data = path.join(root, 'data');
  const settingsFile = path.join(data, 'settings.json');
  const entry = path.join(root, 'electron.mjs');
  await mkdir(home);
  const { bots: [bot] } = seedBotShellHome({ home: data, scale: { bots: 1, messages: 2, inboxEvents: 0, memories: 0 } });
  const settings = JSON.parse(await readFile(settingsFile, 'utf8'));
  await writeFile(settingsFile, JSON.stringify({ ...settings, locale: 'zh-CN', appearance: { mode: 'dark', windowMaterial: 'solid' } }));
  await writeFile(path.join(data, '.native-cli-fixture'), 'isolated');
  await writeFile(path.join(data, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
  await writeFile(entry, `
    import { app, ipcMain } from 'electron';
    globalThis.phase4PoolReads = 0;
    const register = ipcMain.handle.bind(ipcMain);
    ipcMain.handle = (channel, handle) => register(channel, channel === 'runtime:pool:status'
      ? (...args) => { globalThis.phase4PoolReads += 1; return handle(...args); } : handle);
    app.setPath('home', ${JSON.stringify(home)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  let app;
  try {
    const env = {
      HOME: home, SHELL: '/bin/sh', PATH: finderPath, TMPDIR: root,
      DISPLAY: process.env.DISPLAY, XAUTHORITY: process.env.XAUTHORITY,
      PEER_AGENT_HOME: data, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1', PEER_CORE_BINARY_PATH: core,
      PEER_CREDENTIAL_HELPER_PATH: vault, PEER_WORKSPACE_ROOT: bot.path,
    };
    app = await launchElectronTest({ args: [entry], cwd: desktop, env, timeout: 30_000 });
    const page = await app.firstWindow();
    page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
    page.on('pageerror', error => report.pageErrors.push(error.message));
    page.setDefaultTimeout(18_000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
    const window = await app.browserWindow(page);
    assert.deepEqual(await window.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() })),
      { visible: false, focused: false });
    await page.locator('html[data-theme="dark"]').waitFor();
    await page.locator('.bot-settings-button').waitFor();
    const invoke = (method, params) => page.evaluate(([method, params]) => window.peerAgent[method](params), [method, params]);
    const settingsTab = async tab => {
      if (!(await page.locator('.settings-nav').isVisible())) await page.locator('.bot-settings-button').click();
      await page.locator(`[data-settings-section="${tab}"]`).click();
    };
    const desktopShot = async (name, target) => {
      await target.waitFor({ state: 'visible' });
      const bytes = Buffer.from((await cdp.send('Page.captureScreenshot', {
        format: 'png', fromSurface: true, captureBeyondViewport: true, clip: { x: 0, y: 0, width: 1440, height: 900, scale: 1 },
      })).data, 'base64');
      const [width, height] = [bytes.readUInt32BE(16), bytes.readUInt32BE(20)];
      assert.deepEqual([width, height], [2880, 1800]);
      await writeFile(path.join(output, name), bytes);
      report.images[name] = { width, height, sha256: sha256(bytes) };
    };
    await test({ app, bot, data, home, root, page, invoke, settingsTab, desktopShot });
  } finally {
    if (app) await closeDesktop(app);
    await rm(root, { recursive: true, force: true });
  }
}

const engines = page => page.locator('.llm-runtime-engines');
const card = (page, id) => page.locator(`[data-runtime-instance="${id}"]`);
const status = (page, id, kind) => card(page, id).locator(`.llm-runtime-status[data-state="${kind}"]`);
const theme = (page, mode) => page.evaluate(mode => { document.documentElement.dataset.theme = mode; }, mode);
const closeSettings = async page => {
  await page.locator('.settings-nav-header button').click();
  await page.locator('.settings-nav').waitFor({ state: 'hidden' });
};

async function failureCases({ page, home, settingsTab }) {
  await settingsTab('runtimes');
  const codex = card(page, 'codex-default');
  await codex.click();
  const probe = page.getByRole('button', { name: '重新检测', exact: true });
  const bin = path.join(home, '.local/bin');
  const binary = path.join(bin, 'codex');
  await mkdir(bin, { recursive: true });
  for (const [script, state] of [[null, 'missing'],
    ['#!/peer-fixture-missing-runtime-dependency\n', 'spawnFailed'], ['#!/bin/sh\nexec /bin/sleep 10\n', 'timedOut']]) {
    if (script) await writeFile(binary, script, { mode: 0o700 });
    await probe.click();
    await status(page, 'codex-default', state).waitFor();
  }
  const template = await readFile(path.join(source, 'crates/peer-core-rpc/tests/fixtures/runtime-probe-codex.sh'), 'utf8');
  await writeFile(binary, template.replace('    read -r initialized\n', [
    '    read -r initialized', '    read -r models',
    `    printf '%s\\n' '{"id":2,"result":{"data":[],"nextCursor":null}}'`,
    '    while read -r request; do :; done', '',
  ].join('\n')));
  await chmod(binary, 0o700);
  await probe.click();
  await status(page, 'codex-default', 'gated').waitFor();
  const receipt = await page.locator('.runtime-detail-note').innerText();
  assert.match(receipt, /thread resume/);
  assert.match(receipt, /approval callbacks/);
  assert.match(receipt, /引擎模型列表/);
  assert.equal(await page.getByRole('button', { name: '设为全局默认' }).isDisabled(), true);
  report.checks.push('Codex missing, spawn failure, timeout, and handshake-only are distinct and fail closed.');
}

async function realCases({ app, page, home, root, bot, data, invoke, settingsTab, desktopShot }) {
  for (const [engine, destination] of Object.entries({ codex: '.local/bin/codex', opencode: '.opencode/bin/opencode' })) {
    const installedPath = path.join(home, destination);
    await mkdir(path.dirname(installedPath), { recursive: true });
    await symlink(await realpath(realBinaries[engine]), installedPath);
  }
  await settingsTab('providers');
  assert.equal(await engines(page).count(), 0);
  await settingsTab('runtimes');
  for (const [id, version] of [['codex-default', '0.174.0'], ['opencode-default', '2.4.5']]) {
    const probe = await invoke('runtimeInstancesProbe', { instanceId: id });
    const result = probe.probes[0];
    assert.equal(result.version, version, JSON.stringify(result));
    assert.ok(result.admitted, JSON.stringify(result));
    assert.ok(result.installationPath && Number.isFinite(result.elapsedMs));
    report.probes[id] = result;
  }
  await page.getByRole('button', { name: '检测全部', exact: true }).click();
  for (const id of ['codex-default', 'opencode-default']) await status(page, id, 'ready').waitFor();

  const fixturePath = path.join(root, 'qa-acp');
  const cliFixture = await readFile(path.join(source, 'crates/peer-runtime/tests/fixtures/harness-acp.py'));
  await writeFile(fixturePath, cliFixture, { mode: 0o700 });

  const initial = await invoke('runtimeInstancesList');
  const saveFixture = async (id, name, revision) => invoke('runtimeInstancesUpsert', {
    expectedRevision: revision, instance: { manifestId: 'opencode', instanceId: id,
      binaryPath: fixturePath, displayName: name, enabled: true, authMode: 'byos' },
  });
  const idle = await saveFixture('open-qa-idle', 'OpenCode · QA 空闲', initial.revision);
  assert.ok(idle.ok, JSON.stringify(idle));
  const conflict = await saveFixture('open-qa-busy', 'OpenCode · QA 运行', initial.revision);
  assert.deepEqual(conflict, { ok: false, code: 'RUNTIME_INSTANCE_REVISION_CONFLICT', currentRevision: idle.value.revision });
  const busy = await saveFixture('open-qa-busy', 'OpenCode · QA 运行', idle.value.revision);
  assert.ok(busy.ok);
  const fallback = await invoke('runtimeInstancesSetDefault', { instanceId: 'open-qa-idle', expectedRevision: busy.value.revision });
  assert.equal(fallback.value.defaultInstanceId, 'open-qa-idle');

  await closeSettings(page);
  await page.locator('.bot-row').filter({ hasText: 'project-000' }).click();
  const submit = (id, text) => invoke('projectAgentSubmitInput', { workspaceId: bot.workspaceId, inputId: id, surface: 'desktop', text });
  const warm = await submit('runtime-warm', 'warm');
  assert.ok(warm.ok, JSON.stringify(warm));
  await page.getByRole('log').getByText('Fixture reply', { exact: true }).waitFor();
  const second = await invoke('projectAgentSubmitInput', { workspaceId: bot.workspaceId, inputId: 'runtime-busy', surface: 'desktop', text: 'stop',
    runtimeOverride: { instanceId: 'open-qa-busy', kind: 'acp', acpProductId: 'opencode' } });
  assert.ok(second.ok, JSON.stringify(second));
  await page.getByRole('log').getByText('Working', { exact: true }).waitFor();
  const pool = await invoke('runtimePoolStatus');
  assert.equal(pool.slots.find(slot => slot.instanceId === 'open-qa-busy')?.state, 'busy', JSON.stringify(pool));
  assert.equal(pool.slots.find(slot => slot.instanceId === 'open-qa-idle')?.state, 'idle', JSON.stringify(pool));

  await settingsTab('runtimes');
  await page.getByText(/运行池 · 2 个受管进程 · 1 个空闲/).waitFor();
  await card(page, 'codex-default').click();
  for (const id of ['codex-default', 'opencode-default']) await status(page, id, 'ready').waitFor();
  await page.waitForFunction(() => !document.querySelector('.llm-runtime-status[data-state="checking"]'));
  for (const [mode, name] of [['dark', 'obsidian'], ['light', 'paper']]) {
    await theme(page, mode);
    const namePart = `${name}-runtime-center.png`;
    report.contrast[namePart] = await page.locator('.runtime-center-header h1, .runtime-center-header p, .llm-runtime-card strong, .llm-runtime-status, .runtime-detail dt, .runtime-detail dd, .runtime-pool-strip')
      .evaluateAll(readContrast);
    await desktopShot(namePart, engines(page));
  }
  await theme(page, 'dark');

  await page.getByRole('button', { name: '克隆账号' }).click();
  const clone = page.getByRole('dialog', { name: '克隆账号实例' });
  await clone.getByRole('textbox', { name: '实例名称' }).fill('Codex · 工作号');
  await clone.getByRole('textbox', { name: /隔离配置目录/ }).fill(root);
  report.contrast['obsidian-runtime-clone-detail.png'] = await clone.locator('h2, p, label span, label small, input, button').evaluateAll(readContrast);
  await desktopShot('obsidian-runtime-clone-detail.png', clone);
  const current = await invoke('runtimeInstancesList');
  const competing = await saveFixture('open-qa-busy', 'OpenCode · QA 运行', current.revision);
  assert.ok(competing.ok);
  await clone.getByRole('button', { name: '保存并检测' }).click();
  await clone.getByText(/配置已在别处更新/).waitFor();
  assert.equal(await clone.getByRole('textbox', { name: '实例名称' }).inputValue(), 'Codex · 工作号');
  await clone.getByRole('button', { name: '重载最新配置' }).click();
  await clone.getByRole('button', { name: '保存并检测' }).click();
  await clone.waitFor({ state: 'hidden' });
  const cloned = (await invoke('runtimeInstancesList')).instances.find(row => row.displayName === 'Codex · 工作号');
  assert.equal(cloned.configDir, root);
  assert.equal(cloned.manifestId, 'codex');

  await page.getByRole('button', { name: '添加引擎' }).click();
  const catalog = page.getByRole('dialog', { name: 'ACP 扩展目录' });
  assert.equal(await catalog.locator('[data-manifest-id]').count(), 11);
  assert.ok(await catalog.locator('[data-manifest-id]').evaluateAll(rows => rows.every(row => {
    const bounds = row.getBoundingClientRect();
    const viewport = row.closest('[role="dialog"]').getBoundingClientRect();
    return bounds.top >= viewport.top && bounds.bottom <= viewport.bottom;
  })), 'All 11 catalog rows must be visible in the capture');
  report.contrast['obsidian-runtime-acp-catalog.png'] = await catalog.locator('h2, p, li strong, li button').evaluateAll(readContrast);
  await desktopShot('obsidian-runtime-acp-catalog.png', catalog);
  await catalog.locator('[data-manifest-id="opencode"]').getByRole('button', { name: '启用' }).click();
  await catalog.waitFor({ state: 'hidden' });
  await status(page, 'opencode-default', 'ready').waitFor();

  await page.getByRole('button', { name: '释放空闲进程' }).click();
  await page.getByText('已释放 1 个空闲进程，跳过 1 个运行中的实例。', { exact: true }).waitFor();
  const afterRelease = await invoke('runtimePoolStatus');
  assert.deepEqual(afterRelease.slots.map(slot => [slot.instanceId, slot.state]), [['open-qa-busy', 'busy']]);

  await card(page, 'open-qa-idle').click();
  await page.getByRole('button', { name: '删除实例', exact: true }).click();
  await page.getByRole('button', { name: '确认删除' }).click();
  await page.getByText('实例已删除，Peer 内置引擎成为全局默认。', { exact: true }).waitFor();
  assert.equal((await invoke('runtimeInstancesList')).defaultInstanceId, 'peer-builtin');

  const countReads = () => app.evaluate(() => globalThis.phase4PoolReads);
  const wake = () => app.evaluate(({ BrowserWindow }) => {
    BrowserWindow.getAllWindows()[0].webContents.send('project-agent:conversation-changed', { workspaceIds: [] });
  });
  assert.ok(await countReads() > 0);
  await closeSettings(page);
  const readsAfter = await countReads();
  await wake();
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(await countReads(), readsAfter, 'Closing settings must unregister pool reads');
  report.checks.push('The mounted pool responds to conversation changes. After closing settings, the same event issues zero pool reads.');
  const editor = page.locator('.bot-composer textarea');
  await editor.fill('保留这条未发送的草稿。');
  const trigger = page.getByRole('button', { name: '本轮执行引擎', exact: true });
  const menu = page.locator('.bot-composer-runtime-picker.pa-dropdown-menu');
  await trigger.click();
  await menu.getByRole('option').filter({ has: page.locator('.pa-dropdown-item-label', { hasText: /^OpenCode$/ }) }).click();
  await page.locator('.bot-composer-runtime.has-override svg[data-executor-kind="opencode"][width="14"]').waitFor();
  const modelPicker = page.getByRole('button', { name: /^引擎模型:/ });
  await modelPicker.click();
  const models = page.locator('.model-selection-popover');
  const model = report.probes['opencode-default'].capabilities.models[0];
  assert.ok(model, 'OpenCode must advertise a selectable model');
  await models.getByRole('option', { name: model, exact: true }).click();
  await page.waitForFunction(async ({ workspaceId, model }) => {
    const draft = await window.peerAgent.projectAgentReadInputDraft({ workspaceId, surface: 'desktop' });
    return draft.snapshot?.draft.runtimeOverride?.instanceId === 'opencode-default' && draft.snapshot.draft.runtimeOverride.model === model;
  }, { workspaceId: bot.workspaceId, model });
  assert.equal(await editor.inputValue(), '保留这条未发送的草稿。');
  await trigger.click();
  for (const [mode, name] of [['dark', 'obsidian'], ['light', 'paper']]) {
    await theme(page, mode);
    const namePart = `${name}-composer-runtime-switcher.png`;
    await menu.getByRole('option', { name: /Codex CLI/ }).waitFor();
    report.contrast[namePart] = await menu.locator('.pa-dropdown-item-label, .pa-dropdown-item-hint, .pa-dropdown-footer-action').evaluateAll(readContrast);
    report.geometry[namePart] = await menu.locator('[role=option]').evaluateAll(options => options.map(option => ({
      label: option.textContent.trim(), border: getComputedStyle(option).borderTopWidth,
    })));
    assert.ok(report.geometry[namePart].every(row => row.border === '0px'));
    await desktopShot(namePart, menu);
  }
  await page.keyboard.press('Escape');
  assert.equal(await trigger.evaluate(element => element === document.activeElement), true);
  await trigger.click();
  await menu.getByRole('button', { name: '管理执行引擎…' }).click();
  await engines(page).waitFor();
  await closeSettings(page);
  assert.equal(await editor.inputValue(), '保留这条未发送的草稿。');
  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  await page.getByRole('tab', { name: '大脑与能力', exact: true }).click();
  const bindingPicker = page.locator('.bot-runtime-binding-row .pa-dropdown-trigger');
  const bindingMenu = page.locator('.bot-composer-runtime-picker.pa-dropdown-menu');
  await bindingPicker.click();
  await bindingMenu.getByRole('option', { name: /Codex · 工作号/ }).click();
  await page.locator('.bot-runtime-binding-row[aria-busy="false"]').getByText(/Codex · 工作号 · 就绪/).waitFor();
  const profilePath = path.join(data, 'projects', bot.workspaceId, 'profile.json');
  const readBinding = async () => JSON.parse(await readFile(profilePath, 'utf8')).runtimeBinding;
  assert.equal((await readBinding()).instanceId, cloned.instanceId);
  await bindingPicker.click();
  await bindingMenu.getByRole('option', { name: '跟随全局默认', exact: true }).click();
  await page.locator('.bot-runtime-binding-row[aria-busy="false"]').getByText(/Peer 内置引擎 · 就绪/).waitFor();
  assert.equal(await readBinding(), undefined);
  await page.locator('.bot-drawer-close:visible').click();
  // The dock keeps an inert, aria-hidden subtree for continuity.
  await page.getByRole('button', { name: '执行引擎', exact: true }).waitFor({ state: 'hidden' });
  report.checks.push('The Bot drawer saved the exact cloned account ID and then restored global inheritance.');
  report.checks.push('Manifest catalog, native discovery, clone conflict, default deletion, idle release with a busy slot, composer switching, settings deep link and draft continuity.');
}

try {
  await fixture(failureCases);
  if (realBinaries.codex) await fixture(realCases);
  assert.deepEqual(report.consoleErrors, []);
  assert.deepEqual(report.pageErrors, []);
  for (const [name, contrast] of Object.entries(report.contrast)) {
    assert.ok(contrast.length && contrast.every(row => row.ratio >= 4.5), JSON.stringify({ name, contrast }));
  }
} catch (error) {
  report.failure = String(error?.stack ?? error);
  throw error;
} finally {
  await writeFile(path.join(output, 'receipt.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(`Runtime engine evidence: ${output}`);
}
