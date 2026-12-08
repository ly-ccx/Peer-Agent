// Capture a built baseline and candidate at the same isolated Electron viewport.
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { execFileSync } from 'node:child_process';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';

assert.equal(process.env.PEER_ELECTRON_SHOW_WINDOW, '0');
assert.ok(process.env.PEER_CORE_BINARY_PATH && process.env.PEER_CREDENTIAL_HELPER_PATH, 'Supply isolated native fixture binaries');
const [baselineDir, outputDir] = process.argv.slice(2);
assert.ok(baselineDir && outputDir, 'Usage: rc52-shell-polish-capture.mjs <baseline desktop directory> <output directory>');
const baseline = resolve(baselineDir);
const output = resolve(outputDir);
const desktop = fileURLToPath(new URL('..', import.meta.url));
const workspace = mkdtempSync(join(tmpdir(), 'peer-183-electron-'));
mkdirSync(output, { recursive: true });

function ipcFixture(channel, payload, next) {
  if (channel === 'llm:list') return [{ id: 'fixture-model', groupId: 'fixture-channel', name: '验收模型', model: 'Fixture',
    provider: 'openai', apiKeyConfigured: true, authMethod: 'api_key', enabled: true }];
  if (channel === 'mcp:list-installed') return [{
    id: 'mcp-fixture', displayName: '文档服务', urlPreview: 'https://example.invalid/mcp', enabled: true,
    transport: 'streamable_http', auth: { mode: 'oauth2', oauth: { tokenStatus: 'available' } },
    tools: [], resources: [], prompts: [],
  }];
  if (channel === 'mcp:list-credentials') return [];
  if (channel === 'project-agent:submit-input') {
    globalThis.captureSends.push(payload);
    return { ok: false, code: 'FIXTURE_REJECTED', message: 'Rejected by isolated input fixture.' };
  }
  return next();
}

const revision = cwd => execFileSync('git', ['rev-parse', 'HEAD'], { cwd, encoding: 'utf8' }).trim();
const evidence = { baseline: revision(baseline), candidate: revision(desktop), platform: process.platform, themes: {} };
const frameWidth = 1440, frameHeight = 900;
const seed = join(workspace, 'seed');
const { bots } = seedBotShellHome({ home: seed, scale: { bots: 3, messages: 2, inboxEvents: 0, memories: 0 } });
for (const [index, bot] of bots.entries()) {
  const file = join(seed, 'projects', bot.workspaceId, 'profile.json');
  const profile = JSON.parse(readFileSync(file));
  profile.displayName = ['项目助手', '代码助手', '文档助手'][index];
  profile.avatar = { kind: 'generated', shape: ['circle', 'square', 'pill'][index], color: ['#475569', '#0891b2', '#d97706'][index], variant: 0 };
  writeFileSync(file, JSON.stringify(profile));
}
const primary = process.platform === 'darwin' ? 'Meta' : 'Control';
const primaryLabel = primary === 'Meta' ? '⌘' : 'Ctrl+';
const configPath = home => join(home, 'settings.json');

async function launch(root, theme, variant) {
  const home = join(workspace, variant + theme);
  cpSync(seed, home, { recursive: true });
  const config = { ...JSON.parse(readFileSync(configPath(home))), theme, shortcuts: { newTask: 'CommandOrControl+T' } };
  writeFileSync(configPath(home), JSON.stringify(config));
  const entry = join(workspace, variant + theme + '.mjs');
  writeFileSync(entry, `
    import { app, ipcMain } from 'electron';
    app.setPath('userData', ${JSON.stringify(home + '-chromium')});
    app.setPath('home', ${JSON.stringify(home)});
    app.commandLine.appendSwitch('force-device-scale-factor', '2');
    app.getVersion = () => '0.1.0-rc.51';
    globalThis.captureSends = [];
    const fixture = ${ipcFixture.toString()};
    const handle = ipcMain.handle.bind(ipcMain);
    ipcMain.handle = (channel, fn) => handle(channel, (event, ...args) => fixture(channel, args[0], () => fn(event, ...args)));
    await import(${JSON.stringify(pathToFileURL(join(root, 'electron/main/main.mjs')).href)});
  `);
  const app = await launchElectronTest({ args: ['--force-color-profile=srgb', entry], cwd: root, env: { ...process.env,
    CI: 'false', VITE_DEV_SERVER_URL: '', PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home,
    PEER_WORKSPACE_ROOT: bots[0].path, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '0',
  } });
  const main = page => page.url().endsWith('/dist/index.html');
  try {
    const page = app.windows().find(main) ?? await app.waitForEvent('window', { predicate: main, timeout: 30000 });
    page.on('dialog', dialog => { void dialog.dismiss().catch(() => {}); });
    page.on('pageerror', error => console.error(variant, theme, error));
    page.setDefaultTimeout(10000);
    const window = await app.browserWindow(page);
    await window.evaluate(win => win.setContentSize(1440, 900));
    await page.setViewportSize({ width: frameWidth, height: frameHeight });
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: frameWidth, height: frameHeight, deviceScaleFactor: 2, mobile: false });
    await page.addStyleTag({ content: '*,*::before,*::after { animation-play-state: paused !important; caret-color: transparent !important; }' });
    const roster = page.locator('[data-entry]').filter({ has: page.getByText('项目助手', { exact: true }) }).first();
    await roster.waitFor();
    await roster.focus();
    await page.keyboard.press('Enter');
    await page.getByText('合成验收消息 1 ordinary', { exact: true }).last().waitFor();
    await roster.locator('.bot-unread').waitFor({ state: 'hidden' });
    await page.mouse.move(1400, 890);
    return { app, page, cdp, home, window };
  } catch (error) {
    await app.close();
    throw error;
  }
}

async function shot(page, cdp, file) {
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  });
  const { data } = await cdp.send('Page.captureScreenshot', {
    format: 'png', fromSurface: true, captureBeyondViewport: true,
    clip: { x: 0, y: 0, width: frameWidth, height: frameHeight, scale: 1 },
  });
  const png = Buffer.from(data, 'base64');
  assert.equal(png.readUInt32BE(16), frameWidth * 2);
  assert.equal(png.readUInt32BE(20), frameHeight * 2);
  if (file) writeFileSync(join(output, file + '.png'), png);
  return data;
}

async function layout(page, selectors) {
  return page.evaluate(selectors => Object.fromEntries(selectors.map(selector => {
    const element = document.querySelector(selector);
    if (!element) return [selector, null];
    const { x, y, width, height } = element.getBoundingClientRect();
    const css = getComputedStyle(element);
    return [selector, { x, y, width, height, marginTop: css.marginTop, marginLeft: css.marginLeft,
      marginBottom: css.marginBottom, marginRight: css.marginRight, paddingLeft: css.paddingLeft,
      borderWidth: css.borderTopWidth, borderRadius: css.borderTopLeftRadius, background: css.backgroundColor,
      appRegion: css.getPropertyValue('app-region') || css.getPropertyValue('-webkit-app-region'),
      outlineStyle: css.outlineStyle, animationName: css.animationName,
    }];
  })), selectors);
}

async function capture(theme) {
  console.log('Capturing', theme, 'baseline');
  const before = await launch(baseline, theme, 'base');
  const expandedSelectors = ['.bot-column', '.bot-sidebar-utilbar', '.bot-main', '.bot-main-head', '.bot-main-head .bot-avatar', '.bot-composer'];
  let expandedBaseline, baseFrame;
  try {
    expandedBaseline = await layout(before.page, expandedSelectors);
    baseFrame = await shot(before.page, before.cdp);
  } finally { await before.app.close(); }

  console.log('Capturing', theme, 'candidate');
  const { app, page, cdp, home, window } = await launch(desktop, theme, 'head');
  const measurements = evidence.themes[theme] = {};
  const save = label => shot(page, cdp, label + '-' + theme);
  try {
    measurements.viewport = await page.evaluate(() => ({
      width: innerWidth, height: innerHeight, dpr: devicePixelRatio, os: document.documentElement.dataset.os,
      theme: document.documentElement.dataset.theme, reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
    }));
    assert.deepEqual(measurements.viewport, { width: 1440, height: 900, dpr: 2, os: process.platform, theme, reducedMotion: true });
    measurements.expanded = await layout(page, expandedSelectors);
    assert.deepEqual(measurements.expanded, expandedBaseline);
    const nextFrame = await save('01-sidebar-expanded-zero-regression');
    measurements.expandedPixelDiff = await app.evaluate(({ nativeImage }, { baseFrame, nextFrame }) => {
      const pixels = data => nativeImage.createFromBuffer(Buffer.from(data, 'base64')).toBitmap();
      const before = pixels(baseFrame), after = pixels(nextFrame);
      let changed = 0;
      for (let i = 0; i < after.length; i += 4) if (before.readUInt32LE(i) !== after.readUInt32LE(i)) changed++;
      return changed;
    }, { baseFrame, nextFrame });
    if (measurements.expandedPixelDiff !== 0) {
      writeFileSync(join(workspace, 'diff-base-' + theme + '.png'), Buffer.from(baseFrame, 'base64'));
      writeFileSync(join(workspace, 'diff-head-' + theme + '.png'), Buffer.from(nextFrame, 'base64'));
      console.error('Pixel comparison frames saved at', workspace);
    }
    assert.equal(measurements.expandedPixelDiff, 0);

    const assertVisible = locator => locator.waitFor({ state: 'visible' });
    await page.keyboard.press(primary + '+Backslash');
    const rail = page.locator('.bot-collapsed-chrome-bar');
    await assertVisible(rail);
    const buttons = rail.locator('button');
    assert.equal(await buttons.count(), 5);
    measurements.collapsed = await layout(page, ['.bot-collapsed-chrome-bar', '.bot-collapsed-chrome-bar button', '.bot-main', '.bot-main-head']);
    const bar = measurements.collapsed['.bot-collapsed-chrome-bar'];
    const paper = measurements.collapsed['.bot-main'];
    assert.equal(bar.height, 38);
    assert.equal(bar.paddingLeft, process.platform === 'darwin' ? '84px' : '14px');
    assert.equal(bar.animationName, 'none');
    assert.deepEqual([paper.marginTop, paper.marginLeft, paper.marginRight, paper.marginBottom, paper.borderWidth], ['38px', '8px', '8px', '8px', '1px']);
    assert.equal(await page.locator('.bot-main-head .bot-sidebar-expand').count(), 0);
    measurements.railButtons = await buttons.evaluateAll(nodes => nodes.map(node => {
      const css = getComputedStyle(node), { width, height, y } = node.getBoundingClientRect();
      return { label: node.getAttribute('aria-label'), disabled: node.disabled, title: node.title, width, height, centerY: y + height / 2,
        background: css.backgroundColor, border: css.borderTopWidth, appRegion: css.getPropertyValue('app-region') || css.getPropertyValue('-webkit-app-region') };
    }));
    const railCenter = process.platform === 'darwin' ? 22 : 19;
    for (const button of measurements.railButtons) {
      assert.deepEqual([button.width, button.height, button.border, button.background],
        [28, 28, '0px', 'rgba(0, 0, 0, 0)']);
      assert.ok(Math.abs(button.centerY - railCenter) <= 0.5, `${button.label} center ${button.centerY}`);
    }
    assert.equal(await page.locator('.bot-resource-layout').getAttribute('data-resource-open'), 'false');
    await page.mouse.click(1200, 250);
    await save('02-sidebar-collapsed-mode-a');
    await window.evaluate(win => win.webContents.send('window:fullscreen-changed', { fullscreen: true }));
    await page.waitForFunction(() => document.querySelector('.app-shell.is-fullscreen'));
    measurements.fullscreenPadding = await rail.evaluate(el => getComputedStyle(el).paddingLeft);
    assert.equal(measurements.fullscreenPadding, '14px');
    await window.evaluate(win => win.webContents.send('window:fullscreen-changed', { fullscreen: false }));
    await page.waitForFunction(() => document.querySelector('.app-shell:not(.is-fullscreen)'));
    await rail.getByRole('button', { name: '展开侧栏' }).click();
    await rail.waitFor({ state: 'hidden' });
    assert.ok(await page.getByRole('button', { name: '收起侧栏' }).evaluate(node => node === document.activeElement));

    await page.keyboard.press(primary + '+F');
    const filterInput = page.locator('.bot-search-frame input');
    await assertVisible(filterInput);
    assert.ok(await filterInput.evaluate(el => el === document.activeElement));
    await page.keyboard.press('Escape');
    await filterInput.waitFor({ state: 'hidden' });
    await page.keyboard.press(primary + '+N');
    const editor = page.locator('.bot-composer textarea');
    assert.ok(await editor.evaluate(el => el === document.activeElement));
    await page.keyboard.press(primary + '+Shift+N');
    const newBotSheet = page.locator('.bot-new-sheet');
    await assertVisible(newBotSheet);
    await page.keyboard.press('Escape');
    await newBotSheet.waitFor({ state: 'hidden' });
    await page.keyboard.press(primary + '+,');
    await page.getByRole('button', { name: '快捷键', exact: true }).click();
    const panel = page.locator('.shortcuts-panel');
    await assertVisible(panel);
    await page.waitForFunction(() => !document.querySelector('.shortcut-recorder')?.disabled);
    assert.equal(await panel.locator('h3').count(), 3);
    const record = action => panel.locator(`[data-action="${action}"]`);
    const resetAll = panel.getByRole('button', { name: '全部恢复默认' });
    const text = el => el.locator('kbd').innerText();
    assert.equal(await text(record('newConversation')), primaryLabel + 'N');
    assert.equal(await text(record('newBot')), primary === 'Meta' ? '⌘⇧N' : 'Ctrl+Shift+N');
    assert.ok(await resetAll.isDisabled());
    measurements.shortcutCenter = await layout(page, ['.shortcut-group', '.shortcut-row', '.shortcut-recorder']);
    assert.equal(measurements.shortcutCenter['.shortcut-group'].borderWidth, '0px');
    assert.equal(measurements.shortcutCenter['.shortcut-recorder'].background, 'rgba(0, 0, 0, 0)');
    await save('03-settings-shortcuts-center');

    console.log(theme, 'shortcut filter, recording and conflict');
    const filter = panel.getByRole('searchbox');
    await filter.fill(primaryLabel + 'N');
    assert.equal(await panel.locator('.shortcut-recorder').count(), 1);
    await filter.clear();
    const search = record('globalSearch');
    await search.click();
    await search.locator('span').waitFor();
    await page.keyboard.press('Escape');
    assert.ok(await search.isVisible());
    await search.click();
    await search.locator('span').waitFor();
    await page.keyboard.press(primary + '+N');
    await panel.getByText('冲突', { exact: true }).waitFor();
    assert.equal(await text(search), primaryLabel + 'K');
    await search.click();
    await search.locator('span').waitFor();
    await page.keyboard.press(primary + '+Shift+J');
    const customChord = primary === 'Meta' ? '⌘⇧J' : 'Ctrl+Shift+J';
    await search.getByText(customChord, { exact: true }).waitFor();
    console.log(theme, 'native menu and Composer preference');
    const nativeAccelerator = await app.evaluate(({ Menu }) => Menu.getApplicationMenu().items
      .flatMap(item => item.submenu?.items ?? []).find(item => item.label === '全局搜索')?.accelerator);
    assert.match(nativeAccelerator, /^(CommandOrControl|CmdOrCtrl)\+Shift\+J$/);
    await panel.getByRole('radio', { name: primaryLabel + 'Enter', exact: true }).click();
    await panel.getByText('当前换行快捷键：Enter', { exact: true }).waitFor();
    assert.equal(JSON.parse(readFileSync(configPath(home))).shortcuts.sendMessage, 'mod-enter');
    await page.locator('.settings-nav-header button').click();
    const searchButton = page.locator('.bot-sidebar-utilbar').getByRole('button', { name: '全局搜索' });
    assert.match(await searchButton.getAttribute('title'), /J\)$/);
    await page.keyboard.press(primary + '+K');
    assert.equal(await page.locator('.conversation-search').count(), 0);
    await page.keyboard.press(primary + '+Shift+J');
    await assertVisible(page.locator('.conversation-search'));
    await page.keyboard.press('Escape');
    await page.locator('.conversation-search').waitFor({ state: 'hidden' });
    await editor.focus();
    await page.keyboard.insertText('验收草稿');
    await page.waitForFunction(() => document.querySelector('.bot-composer textarea').value === '验收草稿');
    assert.match(await editor.getAttribute('title'), /Enter 换行$/);
    await editor.press('Enter');
    assert.equal(await editor.inputValue(), '验收草稿\n');
    assert.equal(await app.evaluate(() => globalThis.captureSends.length), 0);
    await editor.press(primary + '+Enter');
    await page.waitForFunction(() => document.querySelector('.bot-composer'));
    const wait = async (count) => {
      for (let i = 0; i < 50; i++) {
        const observed = await app.evaluate(() => globalThis.captureSends.length);
        if (observed === count) return;
        await new Promise(done => setTimeout(done, 100));
      }
      assert.equal(await app.evaluate(() => globalThis.captureSends.length), count);
    };
    await wait(1);
    await page.keyboard.press(primary + '+,');
    await page.getByRole('button', { name: '快捷键', exact: true }).click();
    await search.getByText(customChord, { exact: true }).waitFor();
    await search.locator('..').getByRole('button', { name: '恢复默认', exact: true }).click();
    await search.getByText(primaryLabel + 'K', { exact: true }).waitFor();
    assert.ok(await resetAll.isEnabled(), 'per-row reset preserves send preference');
    await resetAll.click();
    await panel.getByText(/当前换行快捷键：.*Enter/).waitFor();
    assert.equal(JSON.parse(readFileSync(configPath(home))).shortcuts.newTask, 'CommandOrControl+T');
    assert.ok(await resetAll.isDisabled());
    await page.locator('.settings-nav-header button').click();
    console.log(theme, 'default Composer keyboard');
    await page.locator('.shortcuts-panel').waitFor({ state: 'hidden' });
    await editor.fill('默认发送草稿');
    await page.waitForFunction(() => document.querySelector('.bot-composer textarea').value === '默认发送草稿');
    await editor.press('Shift+Enter');
    assert.equal(await editor.inputValue(), '默认发送草稿\n');
    await editor.press('Enter');
    await wait(2);
    measurements.shortcuts = { recorded: customChord, nativeAccelerator, composerSendRequests: 2, preservedLegacy: true };

    console.log(theme, 'Dropdown and MCP menus');
    await page.keyboard.press(primary + '+Shift+P');
    await page.getByRole('tab', { name: '大脑与能力' }).click();
    const runtime = page.locator('.bot-runtime-binding-row').getByRole('button');
    await runtime.focus();
    await page.keyboard.press('Enter');
    const list = page.locator('.pa-dropdown-list:visible').first();
    await assertVisible(list);
    await page.waitForFunction(() => document.activeElement?.classList.contains('pa-dropdown-list'));
    measurements.dropdown = (await layout(page, ['.pa-dropdown-list']))['.pa-dropdown-list'];
    assert.equal(measurements.dropdown.outlineStyle, 'none');
    const activeOption = await list.getAttribute('aria-activedescendant');
    await page.keyboard.press('ArrowDown');
    assert.notEqual(await list.getAttribute('aria-activedescendant'), activeOption);
    await page.keyboard.press('Escape');
    assert.ok(await runtime.evaluate(el => el === document.activeElement));

    const workbenchEntry = page.getByRole('button', { name: '管理全局插件库', exact: true });
    await workbenchEntry.click();
    await page.getByRole('tab', { name: /^MCP / }).click();
    const service = page.locator('.mcp-card').filter({ hasText: '文档服务' });
    await service.click();
    const trigger = page.locator('.mcp-drawer .pa-overflow-trigger');
    await trigger.focus();
    await page.keyboard.press('Enter');
    const menu = page.locator('.mcp-drawer .pa-overflow-menu');
    await assertVisible(menu);
    assert.equal(await menu.getByRole('menuitem').count(), 3);
    measurements.mcp = await layout(page, ['.mcp-card', '.mcp-detail-header .mcp-health', '.mcp-drawer .pa-overflow-trigger',
      '.mcp-drawer .pa-overflow-menu', '.mcp-drawer .pa-overflow-menu button']);
    assert.equal(measurements.mcp['.mcp-drawer .pa-overflow-trigger'].borderWidth, '0px');
    assert.equal(measurements.mcp['.mcp-drawer .pa-overflow-menu'].borderWidth, '1px');
    assert.equal(measurements.mcp['.mcp-drawer .pa-overflow-menu button'].outlineStyle, 'none');
    assert.ok((await menu.getByRole('menuitem').evaluateAll(items => items.map(item => getComputedStyle(item).borderTopWidth))).every(width => width === '0px'));
    assert.equal(measurements.mcp['.mcp-detail-header .mcp-health'].background, 'rgba(0, 0, 0, 0)');
    await save('04-mcp-overflow-menu-clean');
    await page.keyboard.press('ArrowDown');
    assert.ok(await menu.getByRole('menuitem').nth(1).evaluate(el => el === document.activeElement));
    await page.keyboard.press('Escape');
    assert.ok(await trigger.evaluate(el => el === document.activeElement));

    await page.keyboard.press('Escape');
    await page.locator('.mcp-drawer').waitFor({ state: 'hidden' });
    await page.locator('.bot-main-page .bot-back').click();
    const global = JSON.parse(readFileSync(join(home, 'projects/global-bot-bootstrap.json')));
    assert.ok(global.complete);
    const globalHistory = [
      { id: 'global-fixture-user', role: 'user', kind: 'user_input', content: '全局验收提问', createdAt: '2026-12-05T00:00:00Z' },
      { id: 'global-fixture-answer', role: 'assistant', kind: 'agent_reply', content: '全局验收回复', createdAt: '2026-12-05T00:00:01Z' },
    ];
    writeBotShellHistory(home, global.conversationId, globalHistory);
    await page.locator(`[data-entry="bot:${global.workspaceId}"]`).first().click();
    await page.getByText('全局验收回复', { exact: true }).last().waitFor();
    const globalNew = page.locator('.bot-main-head').getByRole('button', { name: '新开对话', exact: true });
    await globalNew.waitFor();
    assert.ok(await globalNew.isEnabled());
    await page.keyboard.press(primary + '+N');
    let boundary;
    for (let i = 0; i < 50 && !boundary; i++) {
      const rows = readFileSync(join(home, 'conversations', global.conversationId + '.jsonl'), 'utf8').trim().split('\n').map(JSON.parse);
      boundary = rows.find(row => row.kind === 'context_boundary');
      if (!boundary) await new Promise(done => setTimeout(done, 100));
    }
    assert.ok(boundary, 'Command+N writes a real context boundary to the existing global conversation');
    measurements.shortcuts.globalConversationBoundary = boundary.id;

    await page.locator('.bot-main').focus();
    await page.keyboard.press(primary + '+BracketLeft');
    await page.locator('.bot-main-head .bot-main-title').filter({ hasText: /^项目助手$/ }).waitFor();
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1040, height: frameHeight, deviceScaleFactor: 2, mobile: false });
    await page.locator('.bot-main-head').getByRole('button', { name: '工作区', exact: true }).click();
    await page.locator('.bot-resource-layout[data-resource-navigation-collapsed="true"]').waitFor();
    await assertVisible(rail);
    measurements.resourceCollapse = await layout(page, ['.bot-collapsed-chrome-bar', '.bot-main', '.bot-column']);
    assert.equal(measurements.resourceCollapse['.bot-collapsed-chrome-bar'].height, 38);
    assert.equal(measurements.resourceCollapse['.bot-main'].marginTop, '38px');
    assert.equal(measurements.resourceCollapse['.bot-column'].width, 0);
    await rail.getByRole('button', { name: '展开侧栏' }).click();
    await rail.waitFor({ state: 'hidden' });
    assert.equal(await page.locator('.bot-resource-layout').getAttribute('data-resource-open'), 'false');
    await assertVisible(page.locator('.bot-column'));

  } catch (error) {
    console.error(error);
    console.error((await page.locator('body').innerText()).slice(0, 5200));
    throw error;
  } finally {
    writeFileSync(join(output, 'dom-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
    await app.close();
  }
}

for (const theme of ['light', 'dark']) await capture(theme);
rmSync(workspace, { recursive: true, force: true });
