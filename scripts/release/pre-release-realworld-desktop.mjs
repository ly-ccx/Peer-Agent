import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { realpath } from 'node:fs/promises';
import { setTimeout as wait } from 'node:timers/promises';

const require = createRequire(new URL('../../apps/desktop/package.json', import.meta.url));
const { _electron: electron } = require('playwright-core');
const composer = '.bot-composer textarea';

export async function openDesktop(artifact, env, profile) {
  const app = await electron.launch({
    executablePath: artifact.executable,
    args: [`--user-data-dir=${profile}`, '--force-device-scale-factor=2', '--force-color-profile=srgb'],
    env: { ...env, PEER_ELECTRON_TEST_WINDOW: 'hidden' },
    timeout: 30_000,
  });
  try {
    const errors = [];
    app.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    const page = await app.firstWindow({ timeout: 30_000 });
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    page.setDefaultTimeout(9_000);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const cdp = await page.context().newCDPSession(page);
    const info = await app.evaluate(({ app }) => ({
      packaged: app.isPackaged, appPath: app.getAppPath(), userData: app.getPath('userData'),
      home: process.env.HOME, path: process.env.PATH, pid: process.pid,
      renderer: app.getAppMetrics().filter(row => row.type === 'Tab').map(row => row.pid),
      mockKeys: Object.keys(process.env).filter(key => /^PEER_MOCK/i.test(key)),
    }));
    const hidden = await app.evaluate(({ BrowserWindow }) => {
      const windows = BrowserWindow.getAllWindows();
      return windows.length > 0 && windows.every(win => !win.isVisible() && !win.isFocused());
    });
    assert.equal(info.packaged, true);
    assert.equal(info.appPath, artifact.asar);
    assert.equal(await realpath(info.userData), await realpath(profile));
    assert.equal(info.home, env.HOME);
    assert.equal(info.path, env.PATH);
    assert.deepEqual(info.mockKeys, []);
    assert.ok(hidden, 'The shipping window must remain hidden and unfocused');
    await page.locator('.bot-usage-button').waitFor();
    return { app, page, cdp, errors, info: { ...info, hidden } };
  } catch (error) {
    await closeDesktop(app);
    throw error;
  }
}

export async function closeDesktop(app) {
  const child = app.process();
  try {
    await Promise.race([
      app.close(),
      wait(8_000, undefined, { ref: false }).then(() => { throw Error('Electron quit timed out'); }),
    ]);
  } catch (error) {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
    await wait(300);
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    throw error;
  }
}

async function closeSettings(page) {
  const header = page.locator('.settings-nav-header');
  const close = header.locator('button');
  if (!await close.isVisible()) return;
  await close.click();
  await header.waitFor({ state: 'hidden' });
}

async function chooseBot(page, name, { verifyHistory = false } = {}) {
  await closeSettings(page);
  const anchor = page.getByText('已读取历史会话锚点', { exact: true }).filter({ visible: true }).first();
  if (await page.locator(composer).isVisible() && await anchor.isVisible()) return;
  const roster = page.locator('[data-entry]').filter({ has: page.getByText(name, { exact: true }) }).first();
  await roster.press('Enter');
  await page.locator(composer).waitFor();
  if (verifyHistory) await anchor.waitFor();
}

export async function measureTyping(desktop, name) {
  const { page, cdp } = desktop;
  await chooseBot(page, name, { verifyHistory: true });
  const editor = page.locator(composer);
  await editor.focus();
  const input = 'abcdefghij klmnopqr '.repeat(10);
  assert.equal(input.length, 200);
  await editor.evaluate(el => {
    const frames = [], composition = [];
    for (const event of ['compositionstart', 'compositionupdate', 'compositionend']) {
      el.addEventListener(event, entry => composition.push([event, entry.data]));
    }
    el.addEventListener('input', ({ isComposing }) => {
      const started = performance.now();
      const frame = { value: el.value, isComposing, ms: null };
      frames.push(frame);
      requestAnimationFrame(() => { frame.ms = performance.now() - started; });
    });
    window.releaseGateTyping = { frames, composition };
  });
  let expected = '';
  for (const character of input) {
    expected += character;
    await page.keyboard.press(character === ' ' ? 'Space' : character);
    await page.waitForFunction(value => {
      const frame = window.releaseGateTyping.frames.at(-1);
      return frame?.value === value && frame.ms !== null;
    }, expected, { polling: 'raf', timeout: 1500 });
  }
  assert.equal(await editor.inputValue(), input);
  await cdp.send('Input.imeSetComposition', { text: 'zhongwen', selectionStart: 8, selectionEnd: 8 });
  await cdp.send('Input.imeSetComposition', { text: '中文', selectionStart: 2, selectionEnd: 2 });
  await cdp.send('Input.insertText', { text: '中文' });
  assert.equal(await editor.inputValue(), input + '中文');
  assert.equal(await editor.evaluate(el => el === document.activeElement), true);
  await page.waitForFunction(() => {
    const { frames } = window.releaseGateTyping;
    return frames.length > 200 && frames.every(row => Number.isFinite(row.ms));
  });
  const { frames, composition } = await page.evaluate(() => window.releaseGateTyping);
  const samplesMs = frames.slice(0, 200).map(row => row.ms);
  const imeSamplesMs = frames.slice(200).map(row => row.ms);
  const values = [...samplesMs, ...imeSamplesMs].sort((a, b) => a - b);
  assert.equal(samplesMs.length, 200);
  assert.ok(composition.some(([event]) => event === 'compositionstart'));
  assert.ok(composition.some(([event, text]) => event === 'compositionend' && text === '中文'));
  return { input: input + '中文', samplesMs, imeSamplesMs, composition,
    p95Ms: values[Math.ceil(values.length * 0.95) - 1], maxMs: values.at(-1) };
}

export async function inspectSidebar(page, name) {
  await chooseBot(page, name);
  const header = page.locator('.bot-main-head');
  const actions = header.locator('.bot-profile');
  await header.locator('.bot-work-panel-toggle').waitFor();
  assert.equal(await actions.count(), 3);
  await header.locator('.bot-cap-trigger').waitFor();
  await header.getByRole('button', { name: '工作区', exact: true }).waitFor();
  const headerActions = await actions.evaluateAll(buttons => buttons.map(button => button.getAttribute('aria-label')));
  const sidebar = page.locator('.bot-column');
  const bounds = locator => locator.evaluate(el => {
    const box = el.getBoundingClientRect();
    return { x: box.x, y: box.y, width: box.width, height: box.height, overflow: el.scrollWidth - el.clientWidth };
  });
  const pinned = sidebar.locator('.ws-pins');
  const before = { pinArea: await bounds(pinned), toolbar: await bounds(sidebar.locator('.bot-sidebar-utilbar')) };
  await page.keyboard.press('Meta+Backslash');
  const rail = page.locator('.bot-collapsed-chrome-bar');
  await rail.waitFor();
  const collapsed = await bounds(rail);
  assert.equal(collapsed.height, 38);
  assert.equal(collapsed.overflow, 0);
  await rail.getByRole('button', { name: '展开侧栏' }).click();
  await rail.waitFor({ state: 'hidden' });
  const after = { pinArea: await bounds(pinned), toolbar: await bounds(sidebar.locator('.bot-sidebar-utilbar')) };
  assert.deepEqual(after, before);
  assert.equal(after.pinArea.overflow, 0);
  assert.equal(after.toolbar.overflow, 0);
  return { expanded: before, collapsed, restored: after, headerActions };
}

export function readContrast(elements) {
  const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const paint = color => {
    ctx.fillStyle = color;
    ctx.fillRect(0, 0, 1, 1);
  };
  const luminance = () => {
    const rgb = Array.from(ctx.getImageData(0, 0, 1, 1).data).slice(0, 3).map(value => {
      const channel = value / 255;
      return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
  };
  return elements.filter(el => el.getClientRects().length).map(el => {
    const ancestors = [];
    for (let node = el; node; node = node.parentElement) ancestors.unshift(node);
    ctx.clearRect(0, 0, 1, 1);
    paint(getComputedStyle(document.documentElement).getPropertyValue('--paper-base'));
    for (const node of ancestors) paint(getComputedStyle(node).backgroundColor);
    const background = luminance();
    paint(getComputedStyle(el).color);
    const foreground = luminance();
    return { text: el.textContent.trim(), ratio: (Math.max(background, foreground) + 0.05) /
      (Math.min(background, foreground) + 0.05) };
  });
}

function validateContrast(contrast) {
  assert.ok(contrast.length > 0 && contrast.every(row => row.ratio >= 4.5), JSON.stringify(contrast));
}

async function usageModal(page, capture, record) {
  const launch = page.locator('.bot-usage-button');
  await launch.click();
  const modal = page.locator('.usage-quota-modal');
  // Opt in solely to the synthetic Codex log written under the isolated HOME.
  await modal.locator('.usage-quota-nav-row').filter({ hasText: /Codex/ }).click();
  const enable = modal.getByRole('button', { name: '开启本机统计' });
  if (await enable.isVisible()) await enable.click();
  await modal.locator('.usage-quota-nav-row').first().click();
  await modal.getByRole('button', { name: '费用', exact: true }).click();
  const period = modal.locator('.usage-quota-period select');
  for (const [value, days] of [['7d', 7], ['30d', 30]]) {
    await period.selectOption(value);
    await page.waitForFunction(days => document.querySelectorAll('.usage-quota-modal .usage-quota-day').length === days, days);
  }
  const headline = modal.locator('.usage-quota-chart-headline');
  await headline.getByText(/订阅参考\s*≈/).waitFor();
  record.overview = await headline.innerText();
  assert.match(record.overview, /\$/);
  assert.match(record.overview, /[¥￥]/);
  const currency = modal.getByRole('combobox', { name: '图表币种' });
  const currencies = await currency.locator('option').allTextContents();
  assert.deepEqual(currencies.sort(), ['CNY', 'USD']);
  await currency.selectOption('CNY');
  assert.ok(await modal.locator('[data-cost-basis="apiActualByCurrency"] [data-series]').count() > 0);
  assert.equal(await modal.locator('[data-cost-basis="subscriptionEquivalentByCurrency"]').count(), 0);
  await currency.selectOption('USD');
  const detailedDay = modal.locator('.usage-quota-day').filter({ has: page.locator('[data-cost-basis="subscriptionEquivalentByCurrency"] [data-series="codex"]') });
  await detailedDay.hover();
  const tooltip = modal.getByRole('tooltip');
  await tooltip.waitFor();
  record.tooltip = await tooltip.innerText();
  assert.match(record.tooltip, /Codex/);
  assert.match(record.tooltip, /API 实耗/);
  assert.match(record.tooltip, /订阅折算参考/);
  assert.match(record.tooltip, /≈/);
  record.modalGeometry = await modal.evaluate(el => ({
    overflow: [el, el.querySelector('.usage-quota-content'), el.querySelector('.usage-quota-nav')]
      .map(node => node.scrollWidth - node.clientWidth),
    navWidth: el.querySelector('.usage-quota-nav').getBoundingClientRect().width,
    contentWidth: el.querySelector('.usage-quota-content').getBoundingClientRect().width,
  }));
  assert.ok(record.modalGeometry.overflow.every(px => px <= 0), JSON.stringify(record.modalGeometry));
  record.modalContrast = await modal.locator('.usage-quota-chart-headline strong, [role=tooltip] strong')
    .evaluateAll(readContrast);
  validateContrast(record.modalContrast);
  await capture('usage-dialog-expanded');
  await page.keyboard.press('Escape');
  await modal.waitFor({ state: 'hidden' });
  await page.waitForFunction(() => document.querySelector('.bot-usage-button') === document.activeElement);
}

async function settingsTabs(page, record) {
  await page.locator('.bot-settings-button').click();
  const groups = page.locator('.settings-nav-group');
  await groups.first().waitFor();
  const sections = await groups.evaluateAll(rows => rows.map(row =>
    [...row.querySelectorAll('[data-settings-section]')].map(tab => tab.getAttribute('data-settings-section'))));
  assert.deepEqual(sections, [
    ['general', 'appearance', 'instructions', 'shortcuts'],
    ['runtimes', 'providers', 'routing', 'usage'],
    ['rules', 'remote'],
    ['updates', 'archived'],
  ]);
  record.tabs = [];
  for (const section of sections.flat()) {
    const tab = page.locator(`[data-settings-section="${section}"]`);
    const name = (await tab.innerText()).trim();
    await tab.click();
    await page.locator(`[data-settings-section="${section}"][aria-current="page"]`).waitFor();
    const content = page.locator('.settings-content');
    await page.waitForFunction(() => document.querySelector('.settings-content')?.innerText.trim().length > 0);
    record.tabs.push({ name, heading: (await content.locator('h1,h2,h3').allTextContents())[0] ?? null });
  }
  await page.locator('[data-settings-section="usage"]').click();
}

async function usageBreakdown(page, record, { narrow = false } = {}) {
  const usage = page.locator('.usage-settings');
  await usage.getByRole('tab', { name: '按模型', exact: true }).click();
  const table = usage.getByRole('tabpanel').locator('.usage-stats-table');
  const row = table.locator('tbody tr').filter({ hasText: /gpt-5\.4/ }).first();
  const trigger = row.locator('.usage-breakdown__trigger');
  await trigger.waitFor();
  const readRow = () => row.evaluate(el => {
    const button = el.querySelector('.usage-breakdown__trigger');
    const content = document.getElementById(button.getAttribute('aria-controls'));
    const panel = content.querySelector('.usage-breakdown__panel');
    const css = panel && getComputedStyle(panel);
    const grid = panel?.querySelector('dl');
    const nested = [...(panel?.querySelectorAll('dl, .usage-breakdown__item') ?? [])];
    return {
      height: el.getBoundingClientRect().height,
      expanded: button.getAttribute('aria-expanded') === 'true' && content.getAttribute('aria-hidden') === 'false',
      overflow: [el.closest('.usage-stats-table-wrap'), el.querySelector('.usage-stats-name'), panel, grid]
        .filter(Boolean).map(node => node.scrollWidth - node.clientWidth),
      frame: css && [css.borderTopWidth, css.borderRightWidth, css.borderBottomWidth, css.borderLeftWidth],
      nestedBorders: nested.filter(node => ['Top', 'Right', 'Bottom', 'Left'].some(side =>
        parseFloat(getComputedStyle(node)[`border${side}Width`]) > 0)).length,
      text: panel?.innerText,
      shadow: css?.boxShadow,
    };
  });
  if (narrow) {
    await trigger.click();
    await row.locator('.llm-settings-disclosure[data-settled="true"]').waitFor();
    record.narrow = await readRow();
    assert.ok(record.narrow.expanded && record.narrow.height <= 156);
    assert.ok(record.narrow.overflow.every(px => px <= 0));
    assert.equal(record.narrow.nestedBorders, 0);
    await trigger.click();
    await row.locator('.usage-breakdown__panel').waitFor({ state: 'detached' });
    assert.ok((await readRow()).height <= 68);
    return;
  }
  record.collapsed = await readRow();
  await trigger.click();
  await row.locator('.llm-settings-disclosure[data-settled="true"]').waitFor();
  record.expanded = await readRow();
  record.modelRows = await table.locator('.usage-model-name strong').allTextContents();
  record.contrast = await row.locator('strong, .usage-breakdown__trigger, dt, dd').evaluateAll(readContrast);
  await trigger.click();
  await row.locator('.usage-breakdown__panel').waitFor({ state: 'detached' });
  record.restored = await readRow();
  assert.equal(record.collapsed.expanded, false);
  assert.ok(record.collapsed.height > 0 && record.collapsed.height <= 68, JSON.stringify(record));
  assert.equal(record.restored.height, record.collapsed.height);
  assert.equal(record.restored.expanded, false);
  assert.ok(record.expanded.expanded && record.expanded.height <= 156, JSON.stringify(record));
  assert.ok(record.expanded.overflow.every(px => px <= 0), JSON.stringify(record));
  assert.deepEqual(record.expanded.frame.slice(0, 3), ['0px', '0px', '0px']);
  assert.equal(record.expanded.nestedBorders, 0);
  assert.equal(record.expanded.shadow, 'none');
  for (const model of [/gpt-5\.4/i, /deepseek/i, /codex/i]) {
    assert.ok(record.modelRows.some(name => model.test(name)), JSON.stringify(record));
  }
  validateContrast(record.contrast);
}

async function runtimeSettings(page, capture, record, codexVersion) {
  await page.locator('[data-settings-section="providers"]').click();
  await page.getByRole('heading', { name: '模型提供商', exact: true }).waitFor();
  assert.equal(await page.locator('.llm-runtime-engines, .llm-runtime-card').count(), 0);
  record.providersSeparated = true;
  await page.locator('[data-settings-section="runtimes"]').click();
  const engines = page.locator('.llm-runtime-engines');
  await engines.getByRole('button', { name: '检测全部', exact: true }).click();
  const codex = engines.locator('[data-runtime-instance="codex-default"]');
  const openCode = engines.locator('[data-runtime-instance="opencode-default"]');
  await codex.locator('.llm-runtime-status[data-state="ready"]').waitFor();
  await openCode.locator('.llm-runtime-status[data-state="ready"]').waitFor();
  await codex.click();
  record.text = await engines.innerText();
  record.contrast = await engines.locator('.llm-runtime-status[data-state="ready"]').evaluateAll(readContrast);
  assert.match(await codex.innerText(), /就绪\s*·\s*v[\d.]+/);
  assert.ok((await codex.innerText()).includes(codexVersion));
  assert.match(await codex.innerText(), /订阅与账本/);
  assert.doesNotMatch(record.text, /额度来源\s*·\s*(combined|api_ledger|subscription|log)\b/);
  validateContrast(record.contrast);
  record.manifests = await page.evaluate(() => window.peerAgent.runtimeManifestsList());
  assert.ok(record.manifests.manifests.length >= 11);
  const probeStarted = performance.now();
  record.openCode = await page.evaluate(() => window.peerAgent.runtimeInstancesProbe({ instanceId: 'opencode-default' }));
  record.openCodeProbeMs = performance.now() - probeStarted;
  assert.equal(record.openCode.probes[0]?.admitted, true, JSON.stringify(record.openCode));
  assert.ok(record.openCode.probes[0].installationPath);
  assert.match(record.openCode.probes[0].version, /^\d+\.\d+\.\d+(?:[-+][\w.-]+)?$/);
  await capture('settings-runtime-finder-path');

  const connect = engines.getByRole('button', { name: '接入', exact: true });
  if (await connect.isVisible()) {
    await connect.click();
    await page.getByRole('button', { name: '保存并检测', exact: true }).click();
    await engines.getByRole('button', { name: '编辑', exact: true }).waitFor();
    await codex.locator('.llm-runtime-status[data-state="ready"]').waitFor();
  }

  const receipt = await page.evaluate(async () => {
    const api = window.peerAgent;
    const snapshot = await api.runtimeInstancesList();
    const seed = [...snapshot.instances, ...snapshot.discoveredInstances].find(row => row.instanceId === 'opencode-default');
    if (!seed) throw Error('OpenCode was not discovered through the Desktop runtime API');
    const { instanceId: _, builtin: _builtin, createdAt: _createdAt, updatedAt: _updatedAt, ...settings } = seed;
    const instance = { ...settings, instanceId: 'opencode-release-clone', displayName: 'OpenCode release smoke clone' };
    const saved = await api.runtimeInstancesUpsert({ instance, expectedRevision: snapshot.revision });
    if (!saved.ok) return { saved };
    const conflict = await api.runtimeInstancesUpsert({ instance, expectedRevision: snapshot.revision });
    const deletion = await api.runtimeInstancesDelete({ instanceId: instance.instanceId, expectedRevision: saved.value.revision });
    const release = await api.runtimePoolRelease({ all: true });
    return { saved, conflict, deletion, release };
  });
  assert.equal(receipt.saved.ok, true, JSON.stringify(receipt));
  assert.equal(receipt.conflict?.code, 'RUNTIME_INSTANCE_REVISION_CONFLICT');
  assert.equal(receipt.deletion?.ok, true, JSON.stringify(receipt));
  assert.deepEqual(receipt.release, { releasedCount: 0, skippedBusyCount: 0 });
  record.instances = { clone: receipt.saved.value.instance.instanceId, conflict: receipt.conflict.code,
    deleted: receipt.deletion.ok, pool: receipt.release };
}

async function openCodexConversation(page, workspaceId) {
  const projectThreads = () => page.evaluate(async workspace => {
    const rows = await window.peerAgent.conversationsList({ roles: ['project_agent'], includeMessageCount: false });
    return rows.filter(row => row.workspaceId === workspace).map(row => row.id);
  }, workspaceId);
  const existing = new Set(await projectThreads());
  await page.locator('.bot-locked-runtime .unified-runtime-trigger').click();
  await page.getByRole('option', { name: /^使用其他引擎新开空白对话/ }).click();
  const dialog = page.getByRole('dialog', { name: '新开空白对话' });
  await dialog.getByRole('button', { name: '目标执行引擎' }).click();
  await page.getByRole('option', { name: /^Codex CLI/ }).click();
  await dialog.getByRole('button', { name: '创建空白对话' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await page.locator('.bot-composer .unified-runtime-trigger').getByText('Codex CLI', { exact: true }).waitFor();
  const created = (await projectThreads()).filter(id => !existing.has(id));
  assert.equal(created.length, 1, JSON.stringify(created));
  return created[0];
}

export async function submitCodexFromComposer(page, model, text) {
  const trigger = page.locator('.bot-composer .unified-runtime-trigger');
  await trigger.click();
  await page.locator('.unified-runtime-pop[data-surface-state="open"]').getByRole('option', { name: model, exact: true }).click();
  const editor = page.locator(composer);
  await editor.fill(text);
  await editor.press('Enter');
  await page.locator('.bot-locked-runtime').getByRole('button', { name: /^Codex CLI.*已锁定/ }).waitFor();
}

async function composerSurface(page, name, workspaceId, input, capture, record) {
  await chooseBot(page, name, { verifyHistory: true });
  assert.equal(await page.locator(composer).inputValue(), input);
  record.conversationId = await openCodexConversation(page, workspaceId);
  const editor = page.locator(composer);
  assert.equal(await editor.inputValue(), '');
  await editor.fill(input);
  const picker = page.locator('.bot-composer .unified-runtime-trigger');
  const openDirectory = async () => {
    if (await picker.getAttribute('aria-expanded') !== 'true') await picker.click();
    const pop = page.locator('.unified-runtime-pop[data-surface-state="open"]');
    if (await pop.getAttribute('data-view') !== 'engines') await pop.getByRole('button', { name: /切换（/ }).click();
    return pop;
  };
  let menu = await openDirectory();
  const codex = menu.getByRole('option', { name: /^Codex CLI/ });
  const claude = menu.getByRole('option', { name: /Claude Code/ });
  await codex.waitFor();
  record.claude = await claude.innerText();
  record.claudeDisabled = await claude.getAttribute('aria-disabled');
  assert.equal(record.claudeDisabled, 'true');
  assert.match(record.claude, /未.*检测到 CLI|尚未检测|尚未验证|仅探测|不可用/);
  await codex.click();
  await picker.getByText('Codex CLI', { exact: true }).waitFor();
  assert.equal(await editor.inputValue(), input);
  if (await picker.getAttribute('aria-expanded') === 'true') await page.keyboard.press('Escape');
  record.hitTarget = await picker.evaluate(el => {
    const { x, y, width, height } = el.getBoundingClientRect();
    const hit = document.elementFromPoint(x + width / 2, y + height / 2);
    return { width, viewport: innerWidth, reachable: el.contains(hit), hit: hit?.closest('button')?.getAttribute('aria-label') };
  });
  assert.ok(record.hitTarget.reachable, JSON.stringify(record.hitTarget));
  await picker.click();
  const models = page.locator('.unified-runtime-pop[data-surface-state="open"] [role=option]');
  await models.first().waitFor();
  record.models = await models.allTextContents();
  assert.ok(record.models.some(name => /gpt-/i.test(name)), JSON.stringify(record.models));
  assert.ok(record.models.every(name => !/minimax/i.test(name)), JSON.stringify(record.models));
  await page.keyboard.press('Escape');
  menu = await openDirectory();
  record.contrast = await menu.locator('[role=option]:not([aria-disabled=true])').evaluateAll(readContrast);
  validateContrast(record.contrast);
  await capture('chat-composer-runtime');
  await page.keyboard.press('Escape');
  menu = await openDirectory();
  await menu.getByRole('option', { name: /^Peer Core/ }).click();
  await page.locator('.unified-runtime-pop[data-surface-state="open"] .unified-runtime-engine').getByText('Peer Core', { exact: true }).waitFor();
  assert.equal(await page.locator('.bot-composer-runtime-clear').count(), 0);
  assert.equal(await editor.inputValue(), input);
  await page.keyboard.press('Escape');
  menu = await openDirectory();
  await menu.getByRole('option', { name: /^Codex CLI/ }).click();
  await picker.getByText('Codex CLI', { exact: true }).waitFor();
}

export async function captureDesktopTheme({ desktop, theme, name, workspaceId, input, codexVersion, screenshot, record, check }) {
  const { app, page, cdp } = desktop;
  await page.waitForFunction(theme => document.documentElement.dataset.theme === theme, theme);
  const focus = await page.evaluate(() => {
    const styles = getComputedStyle(document.documentElement);
    return ['--ui-focus-color', '--ui-focus-glow', '--ui-focus-ring']
      .map(token => [token, styles.getPropertyValue(token).trim()]);
  });
  record.focus = Object.fromEntries(focus);
  await check(3, theme + ' neutral focus', async () => {
    for (const [token, value] of focus) {
      const channels = /^rgba\((\d+),\s*(\d+),\s*(\d+),/.exec(value)?.slice(1).map(Number);
      assert.ok(channels && Math.max(...channels) - Math.min(...channels) <= 7, token + ' ' + value);
    }
  });
  const capture = async name => {
    assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()
      .some(win => win.isVisible() || win.isFocused())), false);
    const viewport = await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return { width: innerWidth, height: innerHeight, scale: devicePixelRatio };
    });
    const { data } = await cdp.send('Page.captureScreenshot', {
      format: 'png', fromSurface: true, captureBeyondViewport: true,
      clip: { x: 0, y: 0, width: viewport.width, height: viewport.height, scale: 1 },
    });
    await screenshot(`${name}-${theme}.png`, Buffer.from(data, 'base64'), viewport);
  };
  record.usage = {};
  record.runtime = {};
  record.composer = {};
  await chooseBot(page, name, { verifyHistory: true });
  const editor = page.locator(composer);
  if (input && (await editor.inputValue()) !== input) await editor.fill(input);
  await check(4, theme, () => usageModal(page, capture, record.usage));
  if (await page.locator('.usage-quota-modal').isVisible()) await page.locator('.usage-quota-modal .pa-overlay-close').click();
  await check(3, theme, async () => {
    await settingsTabs(page, record);
    await usageBreakdown(page, record.usage);
  });
  await check(3, theme, () => runtimeSettings(page, capture, record.runtime, codexVersion));
  await check(3, theme, async () => {
    await page.locator('.settings-nav-item').getByText('使用统计', { exact: true }).click();
    const viewport = await page.evaluate(() => ({
      width: innerWidth, height: innerHeight, deviceScaleFactor: devicePixelRatio, mobile: false,
    }));
    await cdp.send('Emulation.setDeviceMetricsOverride', { ...viewport, width: 860 });
    try {
      await usageBreakdown(page, record.usage, { narrow: true });
    } finally {
      await cdp.send('Emulation.clearDeviceMetricsOverride');
      await page.waitForFunction(width => innerWidth === width, viewport.width);
    }
  });
  await check(6, theme, () => composerSurface(page, name, workspaceId, input, capture, record.composer));
}
