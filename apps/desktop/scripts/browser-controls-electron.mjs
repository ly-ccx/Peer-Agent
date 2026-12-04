import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const core = path.resolve(desktop, '../../target/debug/peer-native');
const output = path.resolve(process.argv[2]);
const root = await mkdtemp(path.join(os.tmpdir(), 'peer-browser-controls-'));
const data = path.join(root, 'data');
const userData = path.join(root, 'electron');
const externalProfile = process.platform === 'darwin' ? path.join(root, 'Library/Application Support/Google/Chrome')
  : process.platform === 'win32' ? path.join(root, 'AppData/Local/Google/Chrome/User Data')
  : path.join(root, '.config/google-chrome');
const endpointFile = path.join(externalProfile, 'DevToolsActivePort');
const site = createServer((_req, res) => res.end('Peer Browser review fixture'));
let app, chrome;
try {
  await mkdir(output, { recursive: true });
  await mkdir(userData);
  process.env.HOME = root;
  const { bots } = seedBotShellHome({ home: data, scale: { bots: 2, messages: 2, inboxEvents: 0, memories: 0 } });
  const config = path.join(data, 'settings.json');
  const settings = JSON.parse(await readFile(config, 'utf8'));
  await writeFile(config, JSON.stringify({ ...settings, locale: 'en-US', appearance: { mode: 'system', palette: 'default' }, projectAgent: { shell: 'bots', shellIntroDismissed: true } }));
  await writeFile(path.join(data, '.native-cli-fixture'), 'isolated');
  await writeFile(path.join(data, '.synthetic-vault-key'), Buffer.alloc(32, 46), { mode: 0o600 });
  const env = { ...process.env, TMPDIR: root, LOCALAPPDATA: path.join(root, 'AppData/Local'), XDG_CONFIG_HOME: path.join(root, '.config'), PEER_AGENT_HOME: data, PEER_WORKSPACE_ROOT: data, PEER_CORE_BINARY_PATH: core,
    PEER_CREDENTIAL_HELPER_PATH: path.resolve(desktop, '../../target/debug/examples/vault-fixture'),
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1', PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '1' };
  for (const key of ['ELECTRON_RUN_AS_NODE', 'VITE_DEV_SERVER_URL', 'PEER_MODEL_API_KEY', 'PEER_MODEL_BASE_URL', 'PEER_MODEL_ID']) delete env[key];
  const entry = path.join(root, 'entry.mjs');
  const main = pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href;
  const { version } = JSON.parse(await readFile(path.join(desktop, 'package.json'), 'utf8'));
  await writeFile(entry, `import {app} from 'electron';app.setPath('home',${JSON.stringify(root)});app.setPath('userData',${JSON.stringify(userData)});app.getVersion=()=>${JSON.stringify(version)};await import(${JSON.stringify(main)});`);
  await new Promise(resolve => site.listen(0, '127.0.0.1', resolve));
  const origin = 'http://127.0.0.1:' + site.address().port;
  assert.ok(process.env.PEER_BROWSER_EXECUTABLE, 'set the controlled external Chrome executable');
  chrome = spawn(process.env.PEER_BROWSER_EXECUTABLE, [
    '--user-data-dir=' + externalProfile, '--remote-debugging-port=0', '--headless=new', '--disable-background-networking', '--disable-breakpad',
    '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1', '--no-first-run', '--no-default-browser-check', origin,
  ], { env, stdio: 'ignore' });
  const deadline = Date.now() + 15000;
  while (!(await readFile(endpointFile, 'utf8').catch(() => ''))) {
    assert.ok(Date.now() < deadline && chrome.exitCode === null, 'fixture instance failed to expose its endpoint');
    await delay(100);
  }
  app = await launchElectronTest({ args: ['--force-color-profile=srgb', entry], cwd: desktop, env }, 'inactive');
  const isMain = p => p.url().includes('/dist/index.html') && !new URL(p.url()).searchParams.has('window');
  const page = app.windows().find(isMain) ?? await app.waitForEvent('window', { predicate: isMain, timeout: 30000 });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(12000);
  const window = await app.browserWindow(page);
  await window.evaluate(w => w.setContentSize(1440, 960));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setVisibleSize', { width: 1440, height: 960 });
  const button = name => page.getByRole('button', { name, exact: true });
  await page.locator('.bot-app-menu-button').click();
  await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
  await button('Rules & Permissions').click();
  const owner = page.getByLabel('Profile owner');
  const open = async bot => {
    await owner.selectOption(bot.workspaceId);
    await button('Browser sessions and profiles').click();
    await page.getByRole('status').filter({ hasText: 'Disconnected' }).waitFor();
  };
  await open(bots[0]);
  const profiles = page.locator('summary').filter({ hasText: 'Named profiles' });
  const advanced = page.locator('summary').filter({ hasText: 'Advanced paths' });
  await profiles.click();
  await page.getByLabel('New profile name').fill('Research');
  await button('Create').click();
  await button('Select').click();
  await page.getByText('Research · Selected').waitFor();
  await profiles.click();
  assert.ok(!await page.getByLabel('DevToolsActivePort').isVisible());
  const tab = page.locator('.ws-browser-tab').filter({ hasText: origin });
  await button('Auto-detect').click();
  await tab.waitFor();
  // Exercise the real desktop picker route without opening an OS dialog during a silent test.
  await app.evaluate(({ dialog }, file) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [file] }); }, endpointFile);
  await button('Choose file').click();
  await tab.waitFor();
  await advanced.click();
  assert.equal(await page.getByLabel('DevToolsActivePort').inputValue(), endpointFile);
  await page.getByLabel('DevToolsActivePort').fill(endpointFile);
  await button('List tabs in this instance').click();
  await tab.waitFor();
  await advanced.click();
  await tab.click();
  await button('10 min').click();
  await button('Share selected tab').click();
  await button('Reference tab in current chat').waitFor();
  const panel = page.locator('.ws-browser-fields');
  const metrics = [];
  for (const [mode, name] of [['light', 'paper'], ['dark', 'obsidian']]) {
    await page.emulateMedia({ colorScheme: mode, reducedMotion: 'reduce' });
    await page.waitForFunction(m => document.documentElement.dataset.theme === m, mode);
    await cdp.send('Emulation.setVisibleSize', { width: 1440, height: 960 });
    await panel.scrollIntoViewIfNeeded();
    const geometry = await panel.evaluate(el => {
      const measured = node => {
        const s = getComputedStyle(node);
        return { text: node.textContent.slice(0, 75), rect: node.getBoundingClientRect().toJSON(), color: s.color, background: s.backgroundColor };
      };
      const section = el.parentElement;
      const vault = el.closest('.ws-paper');
      const headings = Array.from(el.querySelectorAll('legend,h4'), node => ({
        ...measured(node), fontWeight: getComputedStyle(node).fontWeight,
      }));
      const danger = getComputedStyle(el).getPropertyValue('--state-danger').trim();
      const dangerColor = document.createElement('span');
      dangerColor.style.color = danger;
      el.append(dangerColor);
      const expectedDanger = getComputedStyle(dangerColor).color;
      dangerColor.remove();
      return { theme: document.documentElement.dataset.theme, viewport: [innerWidth, innerHeight], panel: measured(el),
        toggle: measured(section.querySelector('button')), headings, expectedDanger, vault: measured(vault),
        vaultHorizontalOverflow: vault.scrollWidth - vault.clientWidth,
        outerPageScrolls: getComputedStyle(vault.parentElement).overflowY === 'auto',
        cardPadding: [getComputedStyle(el).paddingTop, getComputedStyle(el).paddingBottom],
        scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight,
        sections: Array.from(el.children).filter(n => n.checkVisibility()).map(measured), controls: Array.from(el.querySelectorAll('button,input,select')).filter(n => n.checkVisibility()).map(measured) };
    });
    assert.deepEqual(geometry.viewport, [1440, 960]);
    assert.ok(geometry.scrollWidth <= geometry.clientWidth && geometry.vaultHorizontalOverflow === 0, 'Vault overflows horizontally');
    assert.ok(geometry.scrollHeight <= geometry.clientHeight, 'Inline panel clips its contents');
    const card = geometry.panel.rect;
    assert.equal(card.top - geometry.toggle.rect.bottom, 12, 'Toggle needs 12px before the card');
    assert.deepEqual(geometry.cardPadding, ['13px', '13px']);
    assert.equal(geometry.outerPageScrolls, true);
    assert.deepEqual(geometry.headings.map(h => h.text), ['Connect my Chrome browser', '1. Connect browser', '2. Choose a tab to share', '3. Choose sharing duration']);
    assert.ok(geometry.headings[0].rect.top - card.top >= 12, 'Current session must sit inside the border');
    assert.equal(new Set(geometry.headings.map(h => h.fontWeight)).size, 1);
    for (const [index, section] of geometry.sections.entries()) {
      if (index > 0) assert.ok(section.rect.top >= geometry.sections[index - 1].rect.bottom,
        'Browser controls overlap: ' + section.text);
    }
    for (const control of geometry.controls) {
      const r = control.rect;
      assert.ok(r.left >= card.left && r.right <= card.right && r.top >= card.top && r.bottom < card.bottom,
        'Control crosses the card border: ' + control.text);
      assert.ok(r.top >= Math.max(0, geometry.vault.rect.top) && r.bottom <= Math.min(960, geometry.vault.rect.bottom),
        'Control clipped in capture: ' + control.text);
    }
    for (const action of ['Revoke and disconnect']) {
      assert.equal(geometry.controls.find(c => c.text === action)?.color, geometry.expectedDanger, action);
    }
    metrics.push(geometry);
    await page.screenshot({ path: path.join(output, 'browser-connect-' + mode + '.png'), scale: 'css' });
  }
  await writeFile(path.join(output, 'dom-geometry.json'), JSON.stringify(metrics, null, 2));
  await button('Reference tab in current chat').click();
  await page.waitForFunction(() => Array.from(document.querySelectorAll('textarea')).some(el => el.value.includes('Browser tab:')));
  await page.locator('.bot-app-menu-button').click();
  await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
  await button('Rules & Permissions').click();
  await owner.selectOption(bots[0].workspaceId);
  await button('Browser sessions and profiles').click();
  await button('Revoke and disconnect').click();
  await button('Revoke and disconnect').waitFor({ state: 'detached' });
  assert.equal(chrome.exitCode, null);
  await open(bots[1]);
  await profiles.click();
  assert.equal(await button('Select').count(), 0);
  await open(bots[0]);
  await profiles.click();
  await button('Delete').click();
  await button('Delete sign-in data and revoke grants').click();
  await button('Delete').waitFor({ state: 'detached' });
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({ themes: metrics.map(m => m.theme), chromeAlive: chrome.exitCode === null, ownerIsolation: true, deleted: true }));
} finally {
  if (app) {
    const proc = app.process();
    const timer = setTimeout(() => proc.kill('SIGKILL'), 6000);
    try { await app.close(); } finally { clearTimeout(timer); }
    spawnSync(core, ['core', 'stop'], { env: { ...process.env, PEER_AGENT_HOME: data }, timeout: 8000 });
  }
  if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
    const exited = once(chrome, 'exit');
    const watchdog = setTimeout(() => chrome.kill('SIGKILL'), 3000);
    try {
      chrome.kill('SIGTERM');
      await exited;
    } finally {
      clearTimeout(watchdog);
    }
  }
  site.closeAllConnections();
  site.close();
  await rm(root, { recursive: true, force: true, maxRetries: 3 });
}
