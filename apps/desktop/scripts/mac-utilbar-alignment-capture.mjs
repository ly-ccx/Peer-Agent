// Hidden, unfocused BotListShell capture for the macOS traffic-light toolbar.
// Asserts expanded and collapsed tool buttons share y = 22 and x = 84.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const output = path.resolve(process.argv[2] ?? '');
assert.equal(process.env.PEER_ELECTRON_SHOW_WINDOW, '0');
assert.equal(process.platform, 'darwin', 'this capture checks macOS traffic lights');
assert.ok(output && output !== path.resolve(''), 'pass an output directory');

const core = [process.env.PEER_CORE_BINARY_PATH, path.resolve(desktop, '../../target/debug/peer-native'), path.resolve(desktop, '../../target/release/peer-native')]
  .find(candidate => candidate && existsSync(candidate));
const helper = [process.env.PEER_CREDENTIAL_HELPER_PATH, path.resolve(desktop, '../../target/debug/peer-credential-helper'), path.resolve(desktop, '../../target/release/peer-credential-helper')]
  .find(candidate => candidate && existsSync(candidate));
assert.ok(core, 'PEER_CORE_BINARY_PATH is required');
assert.ok(existsSync(path.join(desktop, 'dist/index.html')), 'build the desktop renderer first');
mkdirSync(output, { recursive: true });

const frame = { x: 0, y: 0, width: 1440, height: 900 };
const toolbarClip = { x: 0, y: 0, width: 480, height: 96 };
const sandbox = mkdtempSync(path.join(tmpdir(), 'peer-mac-utilbar-'));
const entry = path.join(sandbox, 'entry.mjs');
writeFileSync(path.join(sandbox, 'package.json'), JSON.stringify({
  name: 'peer-mac-utilbar-capture',
  version: '0.0.0',
  main: 'entry.mjs',
  type: 'module',
}));
writeFileSync(entry, `
  import { app } from 'electron';
  app.setPath('home', ${JSON.stringify(path.join(sandbox, 'home-root'))});
  app.setPath('userData', ${JSON.stringify(path.join(sandbox, 'chromium'))});
  app.commandLine.appendSwitch('force-device-scale-factor', '2');
  await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
`);

const evidence = { platform: process.platform, core, themes: {} };

function near(actual, expected, label) {
  assert.ok(Math.abs(actual - expected) <= 0.5, `${label}: ${actual} expected ${expected} ± 0.5`);
}

async function launch(theme, mode) {
  const home = path.join(sandbox, theme);
  const { bots } = seedBotShellHome({ home, scale: { bots: 3, messages: 1, inboxEvents: 0, memories: 0 } });
  const configFile = path.join(home, 'settings.json');
  const settings = JSON.parse(readFileSync(configFile, 'utf8'));
  settings.appearance = { mode, palette: 'default', windowMaterial: 'glass' };
  settings.locale = 'zh-CN';
  writeFileSync(configFile, JSON.stringify(settings));
  const env = {
    ...process.env,
    PEER_ELECTRON_SHOW_WINDOW: '0',
    PEER_AGENT_HOME: home,
    PEER_AGENT_DATA_DIR: home,
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_WORKSPACE_ROOT: bots[0].path,
    PEER_CORE_DAEMON: '0',
    PEER_CORE_BINARY_PATH: core,
    CI: 'false',
  };
  delete env.VITE_DEV_SERVER_URL;
  delete env.ELECTRON_RUN_AS_NODE;
  if (helper) env.PEER_CREDENTIAL_HELPER_PATH = helper;
  const app = await launchElectronTest({
    args: ['--force-color-profile=srgb', sandbox],
    cwd: desktop,
    env,
  });
  try {
    const page = await app.firstWindow();
    page.setDefaultTimeout(20000);
    const window = await app.browserWindow(page);
    await window.evaluate((win, viewport) => win.setContentSize(viewport.width, viewport.height), frame);
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: mode });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setDeviceMetricsOverride', { ...frame, deviceScaleFactor: 2, mobile: false });
    await page.addStyleTag({ content: '*,*::before,*::after{animation:none !important;transition:none !important;caret-color:transparent !important}' });
    await page.locator('.bot-shell').waitFor();
    await page.waitForFunction(expected => document.documentElement.dataset.theme === expected && document.documentElement.dataset.os === 'darwin', mode);
    await page.locator('.bot-sidebar-utilbar .bot-util-btn').nth(4).waitFor();
    await page.mouse.move(frame.width - 20, frame.height - 20);
    await page.evaluate(() => { if (document.activeElement instanceof HTMLElement) document.activeElement.blur(); });
    const hidden = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().every(win => !win.isVisible() && !win.isFocused()));
    assert.equal(hidden, true, 'window must stay hidden and unfocused');
    return { app, page };
  } catch (error) {
    await app.close();
    throw error;
  }
}

async function png(page, clip) {
  const buffer = await page.screenshot({ animations: 'disabled', caret: 'hide', scale: 'device', clip });
  assert.equal(buffer.readUInt32BE(16), clip.width * 2, `png width ${buffer.readUInt32BE(16)}`);
  assert.equal(buffer.readUInt32BE(20), clip.height * 2, `png height ${buffer.readUInt32BE(20)}`);
  return buffer;
}

async function buttons(page, rail) {
  return page.locator(rail).evaluate(root => [...root.querySelectorAll('.bot-util-btn')].map(node => {
    const rect = node.getBoundingClientRect();
    const icon = node.querySelector('svg')?.getBoundingClientRect() ?? null;
    return {
      label: node.getAttribute('aria-label'),
      left: rect.left,
      top: rect.top,
      width: rect.width,
      height: rect.height,
      centerY: rect.top + rect.height / 2,
      icon: icon ? { left: icon.left, top: icon.top, width: icon.width, height: icon.height } : null,
    };
  }));
}

function assertRow(row, state) {
  assert.equal(row.length, 5, state);
  for (const button of row) {
    near(button.width, 28, `${state} ${button.label} width`);
    near(button.height, 28, `${state} ${button.label} height`);
    near(button.centerY, 22, `${state} ${button.label} center`);
    near(button.top, 8, `${state} ${button.label} top`);
    near(button.icon?.width ?? -1, 15, `${state} ${button.label} icon width`);
    near(button.icon?.height ?? -1, 15, `${state} ${button.label} icon height`);
  }
  const centers = row.map(button => button.centerY);
  near(Math.max(...centers) - Math.min(...centers), 0, `${state} center spread`);
  near(row[0].left, 84, `${state} panelLeft left`);
  const gaps = row.slice(1).map((button, index) => button.left - (row[index].left + row[index].width));
  for (const gap of gaps) assert.ok(gap >= 2 - 0.5, `${state} gap ${gap} is cramped`);
  return gaps;
}

try {
  for (const [mode, theme] of [['light', 'paper'], ['dark', 'obsidian']]) {
    const { app, page } = await launch(theme, mode);
    try {
      const expanded = await buttons(page, '.bot-sidebar-utilbar');
      const expandedGaps = assertRow(expanded, `${theme} expanded`);
      console.log(theme, 'expanded', expanded.map(button => [button.left, button.top, button.centerY]));
      writeFileSync(path.join(output, `${theme}-expanded-full.png`), await png(page, frame));
      writeFileSync(path.join(output, `${theme}-expanded-toolbar-2x.png`), await png(page, toolbarClip));
      const window = await app.browserWindow(page);
      await window.evaluate(win => win.webContents.send('window:fullscreen-changed', { fullscreen: true }));
      await page.waitForFunction(() => document.querySelector('.app-shell.is-fullscreen'));
      const expandedFullscreen = await buttons(page, '.bot-sidebar-utilbar');
      near(expandedFullscreen[0].left, 10, `${theme} fullscreen expanded left`);
      near(expandedFullscreen[0].centerY, 22, `${theme} fullscreen expanded center`);
      await window.evaluate(win => win.webContents.send('window:fullscreen-changed', { fullscreen: false }));
      await page.waitForFunction(() => document.querySelector('.app-shell:not(.is-fullscreen)'));
      await page.locator('.bot-sidebar-utilbar > button').first().click();
      await page.locator('.bot-collapsed-chrome-bar').waitFor();
      await page.mouse.move(frame.width - 20, frame.height - 20);
      const collapsed = await buttons(page, '.bot-collapsed-chrome-bar');
      const collapsedGaps = assertRow(collapsed, `${theme} collapsed`);
      near(collapsed[0].left - expanded[0].left, 0, `${theme} expand/collapse left delta`);
      near(collapsed[0].top - expanded[0].top, 0, `${theme} expand/collapse top delta`);
      near(collapsed[0].centerY - expanded[0].centerY, 0, `${theme} expand/collapse center delta`);
      writeFileSync(path.join(output, `${theme}-collapsed-full.png`), await png(page, frame));
      writeFileSync(path.join(output, `${theme}-collapsed-toolbar-2x.png`), await png(page, toolbarClip));
      await window.evaluate(win => win.webContents.send('window:fullscreen-changed', { fullscreen: true }));
      await page.waitForFunction(() => document.querySelector('.app-shell.is-fullscreen'));
      const collapsedFullscreen = await buttons(page, '.bot-collapsed-chrome-bar');
      near(collapsedFullscreen[0].left, 14, `${theme} fullscreen collapsed left`);
      near(collapsedFullscreen[0].centerY, 22, `${theme} fullscreen collapsed center`);
      await window.evaluate(win => win.webContents.send('window:fullscreen-changed', { fullscreen: false }));
      evidence.themes[theme] = {
        expanded, collapsed, expandedGaps, collapsedGaps,
        fullscreen: {
          expandedLeft: expandedFullscreen[0].left,
          expandedCenter: expandedFullscreen[0].centerY,
          collapsedLeft: collapsedFullscreen[0].left,
          collapsedCenter: collapsedFullscreen[0].centerY,
        },
      };
      console.log(theme, 'panelLeft', expanded[0].left, collapsed[0].left, 'center', expanded[0].centerY, collapsed[0].centerY);
      console.log(theme, 'gaps', expandedGaps, collapsedGaps);
    } finally {
      await app.close();
    }
  }
  writeFileSync(path.join(output, 'measurements.json'), JSON.stringify(evidence, null, 2) + '\n');
  console.log('wrote', output);
} finally {
  rmSync(sandbox, { recursive: true, force: true });
}
