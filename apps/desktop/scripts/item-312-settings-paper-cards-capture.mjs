// Hidden Electron capture for Frost v2 paper cards. Never shows or focuses a window.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

const output = path.resolve(process.env.PEER_CAPTURE_OUT || process.argv[2] || path.join(os.tmpdir(), 'item-312-settings-paper-cards'));
mkdirSync(output, { recursive: true });
const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = path.resolve(desktop, '../..');
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.join(repo, 'target/debug/peer-native');
const vault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(repo, 'target/debug/examples/vault-fixture');
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-item312-'));
const home = path.join(root, 'data');
const report = {
  windowVisible: null,
  windowFocused: null,
  pageErrors: [],
  consoleErrors: [],
  brainTabCardCount: 0,
  brainCards: [],
  generalDrawerCards: [],
  hasRawUnicodeArrowsInDrawer: null,
  globalGeneralCardCount: 0,
  globalGeneralCards: [],
  globalGeneralOverflow: null,
  providersPage: null,
  images: [],
};
let app;
try {
  const { bots } = seedBotShellHome({ home, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });
  const settingsFile = path.join(home, 'settings.json');
  const settings = JSON.parse(readFileSync(settingsFile, 'utf8'));
  writeFileSync(settingsFile, JSON.stringify({
    ...settings,
    appearance: { ...(settings.appearance ?? {}), mode: 'light', palette: 'default', windowMaterial: 'solid' },
  }));
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 81), { mode: 0o600 });
  try {
    const llm = createLlmConfigStore({
      configFile: path.join(home, 'llm-providers.json'),
      credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
    });
    llm.addProvider({
      provider: 'openai', model: 'glm-5.4', modelLabel: 'GLM-5.4', name: '本机测试服务',
      apiKey: 'disposable-fixture-key', baseUrl: 'http://127.0.0.1:9', wireOverride: 'openai-chat',
    });
    report.providersPage = 'providers';
  } catch (error) {
    report.providersPage = 'routing';
    report.providerSeedError = String(error?.message ?? error);
  }

  const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8'));
  writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
  writeFileSync(path.join(root, 'entry.mjs'), `
    import { app } from 'electron';
    app.setPath('home', ${JSON.stringify(root)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  const env = {
    ...process.env,
    CI: 'false',
    PEER_AGENT_HOME: home,
    PEER_AGENT_DATA_DIR: home,
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_BINARY_PATH: core,
    PEER_CREDENTIAL_HELPER_PATH: vault,
    PEER_ELECTRON_SHOW_WINDOW: '0',
    PEER_WORKSPACE_ROOT: bots[0].path,
  };
  delete env.VITE_DEV_SERVER_URL;
  delete env.PEER_CORE_DAEMON;
  app = await launchElectronTest({ args: [root], cwd: desktop, env });
  const page = await app.firstWindow();
  page.setDefaultTimeout(20_000);
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', error => report.pageErrors.push(error.message));
  const nativeWindow = await app.browserWindow(page);
  const windowState = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  report.windowVisible = windowState.visible;
  report.windowFocused = windowState.focused;
  assert.equal(report.windowVisible, false);
  assert.equal(report.windowFocused, false);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
  await page.waitForFunction(() => innerWidth === 1440 && innerHeight === 900);

  const workspaceId = bots[0].workspaceId;
  const brainTab = page.locator(`#bot-tab-${workspaceId}-brain`);
  const generalTab = page.locator(`#bot-tab-${workspaceId}-general`);
  async function theme(mode) {
    await page.evaluate(next => { document.documentElement.dataset.theme = next; }, mode);
    const expected = mode === 'dark' ? '#212125' : '#ffffff';
    await page.waitForFunction(value => getComputedStyle(document.documentElement).getPropertyValue('--paper-raised').trim().toLowerCase() === value, expected);
  }
  async function shot(filename) {
    await page.evaluate(() => document.fonts.ready);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    writeFileSync(path.join(output, filename), Buffer.from(data, 'base64'));
    report.images.push(filename);
  }
  async function openDrawer(tab) {
    await page.locator('.bot-main-identity').waitFor();
    const expanded = await page.locator('.bot-main-identity').getAttribute('aria-expanded');
    if (expanded !== 'true') await page.locator('.bot-main-identity').click();
    await page.locator(`#bot-tab-${workspaceId}-${tab}`).click();
    await page.locator(`.bot-${tab === 'brain' ? 'brain' : 'settings'}-tab`).waitFor();
  }
  async function openSettings(section) {
    if (await page.locator('.bot-drawer-body').count()) {
      const expanded = await page.locator('.bot-main-identity').getAttribute('aria-expanded');
      if (expanded === 'true') await page.locator('.bot-main-identity').click();
      await page.locator('.bot-drawer-body').waitFor({ state: 'hidden' }).catch(() => {});
    }
    if (await page.locator('.settings-content').count() === 0) await page.locator('.bot-settings-button').click();
    await page.locator(`[data-settings-section="${section}"]`).click();
    await page.locator('.settings-content').waitFor();
  }

  await theme('light');
  await openDrawer('brain');
  await page.locator('.bot-brain-tab .frost-settings-group').nth(3).waitFor();
  report.brainCards = await page.locator('.bot-brain-tab').evaluate(root => {
    const cards = [...root.querySelectorAll('.frost-settings-group')];
    return cards.map(node => {
      const style = getComputedStyle(node);
      return {
        title: node.querySelector('h2')?.textContent?.trim() ?? '',
        backgroundColor: style.backgroundColor,
        borderTopWidth: style.borderTopWidth,
        scrollWidth: node.scrollWidth,
        clientWidth: node.clientWidth,
      };
    });
  });
  report.brainTabCardCount = report.brainCards.length;
  report.hasRawUnicodeArrowsInDrawer = await page.locator('.bot-drawer-body').evaluate(root => {
    const arrows = /[↗→←]/u;
    return [...root.querySelectorAll('button, a')].some(node => arrows.test(node.textContent ?? ''));
  });
  await shot('01-bot-brain-drawer-paper.png');

  await theme('dark');
  await shot('02-bot-brain-drawer-obsidian.png');

  await theme('light');
  await generalTab.click();
  await page.locator('.bot-settings-tab .bot-settings-hero').waitFor();
  await page.locator('.bot-settings-tab .bot-overview-section').waitFor();
  report.generalDrawerCards = await page.locator('.bot-settings-tab').evaluate(root => {
    return [...root.querySelectorAll('.bot-settings-hero, .bot-overview-section, .frost-settings-group, .bot-runtime-settings')].map(node => {
      const style = getComputedStyle(node);
      return {
        className: node.className,
        title: node.querySelector('h2, summary')?.textContent?.trim() ?? '',
        backgroundColor: style.backgroundColor,
        borderTopWidth: style.borderTopWidth,
      };
    });
  });
  await shot('03-bot-general-perms-paper.png');
  await page.locator(`#bot-tab-${workspaceId}-permissions`).click();
  await page.locator('.bot-permissions-tab .bot-access-segments').waitFor();
  await shot('07-bot-permissions-paper.png');

  await openSettings('general');
  await page.locator('.general-panel .frost-settings-group').nth(1).waitFor();
  const generalMetrics = await page.locator('.settings-content').evaluate(root => {
    const paper = getComputedStyle(document.documentElement).getPropertyValue('--paper-raised').trim();
    const cards = [...root.querySelectorAll('.general-panel .frost-settings-group')].map(node => {
      const style = getComputedStyle(node);
      return {
        title: node.querySelector('h2')?.textContent?.trim() ?? '',
        backgroundColor: style.backgroundColor,
        borderTopWidth: style.borderTopWidth,
        paperRaised: paper,
        scrollWidth: node.scrollWidth,
        clientWidth: node.clientWidth,
      };
    });
    return {
      cards,
      scrollWidth: root.scrollWidth,
      clientWidth: root.clientWidth,
    };
  });
  report.globalGeneralCards = generalMetrics.cards;
  report.globalGeneralCardCount = generalMetrics.cards.length;
  report.globalGeneralOverflow = { scrollWidth: generalMetrics.scrollWidth, clientWidth: generalMetrics.clientWidth };
  await shot('04-global-general-paper.png');

  await theme('dark');
  await shot('05-global-general-obsidian.png');

  await theme('light');
  const providersSection = report.providersPage === 'providers' ? 'providers' : 'routing';
  await page.locator(`[data-settings-section="${providersSection}"]`).click();
  await page.locator(providersSection === 'providers' ? '.provider-detail, .provider-master-detail' : '.routing-section-block').first().waitFor();
  report.routingHeadsStacked = await page.locator('.routing-section-head-left').evaluateAll(nodes => nodes.map(node => {
    const title = node.querySelector('.routing-section-title')?.getBoundingClientRect();
    const sub = node.querySelector('.routing-section-sub')?.getBoundingClientRect();
    return Boolean(title && sub && sub.top >= title.bottom - 1 && sub.left <= title.right);
  }));
  await shot('06-global-providers-routing-paper.png');
  await page.locator('[data-settings-section="usage"]').click();
  await page.locator('.usage-channel-section').waitFor();
  await page.locator('.usage-channel-section').scrollIntoViewIfNeeded();
  report.usageCards = await page.locator('.usage-settings').evaluate(root => {
    const section = root.querySelector('.usage-channel-section');
    const sectionStyle = section ? getComputedStyle(section) : null;
    const edge = selector => {
      const node = root.querySelector(selector);
      return node ? getComputedStyle(node).borderBottomWidth : null;
    };
    return {
      sectionBorderTopWidth: sectionStyle?.borderTopWidth ?? null,
      sectionBackground: sectionStyle?.backgroundColor ?? null,
      summaryBorderBottomWidth: edge('.usage-summary'),
      trendBorderBottomWidth: edge('.usage-trend'),
      channelCards: [...root.querySelectorAll('.usage-channel-section .quota-channel-card')].map(node => {
        const style = getComputedStyle(node);
        return { borderTopWidth: style.borderTopWidth, backgroundColor: style.backgroundColor };
      }),
    };
  });
  await shot('08-global-usage-paper.png');

  assert.ok(report.brainTabCardCount >= 4, JSON.stringify(report.brainCards));
  assert.ok(report.brainCards.every(card => card.backgroundColor !== 'rgba(0, 0, 0, 0)' && card.borderTopWidth === '1px'));
  assert.ok(report.generalDrawerCards.length >= 3, JSON.stringify(report.generalDrawerCards));
  assert.ok(report.generalDrawerCards.every(card => card.backgroundColor !== 'rgba(0, 0, 0, 0)' && card.borderTopWidth === '1px'), JSON.stringify(report.generalDrawerCards));
  if (providersSection === 'routing') assert.ok(report.routingHeadsStacked.length >= 2 && report.routingHeadsStacked.every(Boolean), JSON.stringify(report.routingHeadsStacked));
  assert.equal(report.usageCards.summaryBorderBottomWidth, '1px');
  assert.equal(report.usageCards.trendBorderBottomWidth, '1px');
  assert.equal(report.usageCards.sectionBorderTopWidth, '1px');
  assert.notEqual(report.usageCards.sectionBackground, 'rgba(0, 0, 0, 0)');
  assert.ok(report.usageCards.channelCards.every(card => card.borderTopWidth === '0px'), JSON.stringify(report.usageCards));
  assert.equal(report.hasRawUnicodeArrowsInDrawer, false);
  assert.ok(report.globalGeneralCardCount >= 2, JSON.stringify(report.globalGeneralCards));
  assert.ok(report.globalGeneralCards.every(card => card.backgroundColor !== 'rgba(0, 0, 0, 0)' && card.borderTopWidth === '1px' && card.scrollWidth <= card.clientWidth));
  assert.ok(report.globalGeneralOverflow.scrollWidth <= report.globalGeneralOverflow.clientWidth);
  assert.deepEqual(report.pageErrors, []);
  assert.deepEqual(report.consoleErrors, []);
  report.ok = true;
} catch (error) {
  report.error = error?.stack ?? String(error);
  throw error;
} finally {
  writeFileSync(path.join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  await app?.close();
  try { execFileSync(core, ['core', 'stop'], { env: { ...process.env, PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home }, timeout: 8000, stdio: 'ignore' }); } catch { /* already stopped */ }
  rmSync(root, { recursive: true, force: true });
}
