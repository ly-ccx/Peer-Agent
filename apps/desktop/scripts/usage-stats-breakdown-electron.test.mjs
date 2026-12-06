import assert from 'node:assert/strict';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));

// Inject only the preload boundary into the production renderer. Like the real
// preload, a subscription method must have the same identity on every read.
function installPreloadFixture() {
  const query = new URLSearchParams(location.search);
  const locale = query.get('lang') || 'zh-CN';
  const settings = { locale, appearance: { mode: query.get('theme'), windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const date = '2026-12-05';
  const observedAt = new Date().toISOString();
  const priced = {
    inputTokens: 651928, outputTokens: 9035, cacheReadTokens: 249344, cacheWriteTokens: 2048,
    totalTokens: 912355, requestCount: 4, conversationCount: 2, estimatedCostUsd: 1.444, hasPricing: true,
  };
  const unpriced = {
    inputTokens: 95230, outputTokens: 7034, cacheReadTokens: 0, cacheWriteTokens: 0,
    totalTokens: 102264, requestCount: 2, conversationCount: 1, estimatedCostUsd: null, hasPricing: false,
  };
  const longModel = 'anthropic-claude-sonnet-4-5-long-context-extended-thinking-2026-12-preview';
  const byModel = [
    { ...priced, key: 'codex', model: 'gpt-6-sol', label: 'gpt-6-sol', providerName: 'ChatGPT 订阅' },
    { ...unpriced, key: 'preview', model: longModel, label: longModel, providerName: 'Preview API' },
  ];
  const providers = [{
    id: 'codex', groupId: 'codex', provider: 'codex', channelId: 'codex', name: 'ChatGPT 订阅', model: 'gpt-6-sol',
    enabled: true, apiKeyConfigured: true, accountUsageRevision: 'fixture-codex', authMethod: 'oauth_chatgpt',
    inputPrice: 1.25, outputPrice: 5, cacheReadPrice: 0.125, cacheWritePrice: 0,
  }];
  const combined = {
    ...priced, inputTokens: priced.inputTokens + unpriced.inputTokens, outputTokens: priced.outputTokens + unpriced.outputTokens,
    requestCount: 6, conversationCount: 3, totalTokens: priced.totalTokens + unpriced.totalTokens,
  };
  const earlierDays = [
    ['2026-11-29', 260000], ['2026-11-30', 420000], ['2026-12-01', 112000],
    ['2026-12-02', 560000], ['2026-12-03', 380000], ['2026-12-04', 740000],
  ].map(([date, inputTokens]) => ({ ...unpriced, date, inputTokens, outputTokens: 0, totalTokens: inputTokens }));
  const hours = Array.from({ length: 24 }, (_, hour) => ({
    ...(hour === 10 ? combined : { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, requestCount: 0 }),
    hour,
  }));
  const fixture = { failStats: false, failDay: false, readDirectory: 0, holdPricing: false, pricingRequests: 0, dayRequests: [] };
  window.usageStatsFixture = fixture;
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };
  const subscribe = () => () => {};
  const unsupported = async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
  window.peerAgent = new Proxy({
    initialSettings: settings,
    getSettings: async () => settings,
    getBootstrap: async () => ({
      availableLocales: ['zh-CN', 'en-US'], capabilities: [], projects: [], llmProviders: providers,
      session: { sessionId: 'usage-fixture', status: 'local_ready', accessLevel: 'full_access', locale },
    }),
    getShortcutStatus: async () => null,
    modelRoutingGet: async () => ({ routing: { tiers: {}, roles: {}, verifierPreferDifferentFamily: false }, providers: [], singleModel: false }),
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({
      ok: true,
      items: [{
        workspaceId: 'fixture-peer',
        profile: { workspaceId: 'fixture-peer', displayName: 'Peer', kind: 'global', avatar: { kind: 'generated', shape: 'circle', color: 'grey', variant: 0, neck: 'none' } },
        state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview: '', lastActiveAt: observedAt,
      }],
    }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: true, pinned: true, revision: 'fixture' }),
    projectAgentEnsureGlobal: async () => ({ ok: true }),
    projectAgentWorkspaceRequest: async () => {
      fixture.readDirectory++;
      return { ok: true, items: [], snapshots: [], nextCursor: null };
    },
    projectAgentBotTeamsGet: async () => {
      fixture.readDirectory++;
      return { ok: true, groups: [], revision: 'fixture' };
    },
    updaterGetStatus: async () => ({
      currentVersion: '0.1.0-rc.52', channel: 'beta', preference: 'auto', enabled: true, phase: 'idle',
    }),
    llmListProviders: async () => {
      fixture.pricingRequests++;
      if (!fixture.holdPricing) return providers;
      return new Promise(resolve => { fixture.releasePricing = () => resolve(providers); });
    },
    usageGetSnapshot: async ({ includeDaily }) => ({
      schemaVersion: 1, observedAt, account: null, l1: unavailable, l2: [], l3: unavailable, l4: unavailable, interruptions: [],
      ...(includeDaily ? { daily: [] } : {}),
    }),
    usageGetStats: async () => {
      if (fixture.failStats) throw new Error('Fixture stats unavailable');
      return {
        generatedAt: observedAt, totals: { ...combined, pricedConversationCount: 2 }, byModel,
        byProvider: [{ ...priced, key: 'api-provider', label: 'ChatGPT 订阅' }],
        byRole: [{ ...priced, key: 'chat', label: '对话' }],
        notes: { unpricedConversationCount: 1, missingProviderCount: 0, pricingUnit: 'USD', scope: 'fixture' },
      };
    },
    usageGetDaily: async ({ range }) => ({
      range, startDate: earlierDays[0].date, endDate: date, source: 'fixture', days: [...earlierDays, { ...combined, date }],
      totals: {
        totalTokens: earlierDays.reduce((total, day) => total + day.totalTokens, combined.totalTokens),
        requestCount: earlierDays.reduce((total, day) => total + day.requestCount, combined.requestCount),
        pricedRequestCount: 4, estimatedCostUsd: combined.estimatedCostUsd,
        maxTokens: combined.totalTokens, dayCount: 7, activeDayCount: 7,
      },
      notes: { emptyLog: false, scope: 'fixture' },
    }),
    usageGetDay: async ({ date: requestedDay }) => {
      fixture.dayRequests.push(requestedDay);
      if (fixture.failDay) throw new Error('Fixture day unavailable');
      return {
        date: requestedDay, source: 'fixture',
        totals: { ...combined, pricedRequestCount: 4, modelCount: 2, activeHourCount: 1, maxHourTokens: combined.totalTokens },
        byModel: byModel.map(row => ({ ...row, modelProviderId: row.key })),
        hours, notes: { emptyDay: false, scope: 'fixture' },
      };
    },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (typeof key !== 'string' || ['botBus', 'resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      return key.startsWith('on') ? subscribe : unsupported;
    },
  });
}

function readContrast(elements) {
  const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  function fill(color) {
    ctx.fillStyle = color;
    ctx.fillRect(0, 0, 1, 1);
  }
  function luminance() {
    const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data.slice(0, 3), channel => {
      const value = channel / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  }
  return elements.map(element => {
    ctx.clearRect(0, 0, 1, 1);
    const ancestors = [];
    for (let node = element; node; node = node.parentElement) ancestors.unshift(node);
    for (const node of ancestors) fill(getComputedStyle(node).backgroundColor);
    const background = luminance();
    fill(getComputedStyle(element).color);
    const text = luminance();
    return { text: element.textContent.trim(), ratio: (Math.max(background, text) + 0.05) / (Math.min(background, text) + 0.05) };
  });
}

function measureRow(row) {
  const rect = element => element.getBoundingClientRect();
  const center = bounds => bounds.y + bounds.height / 2;
  const name = row.querySelector('strong');
  const trigger = row.querySelector('.usage-breakdown__trigger');
  const panel = document.getElementById(trigger.getAttribute('aria-controls'));
  const icon = trigger.querySelector('svg');
  const triggerStyle = getComputedStyle(trigger);
  const grid = panel.querySelector('dl');
  const box = getComputedStyle(panel);
  const meta = row.querySelector('.usage-stats-meta-row');
  const wrap = row.closest('.usage-stats-table-wrap');
  const content = row.querySelector('.usage-stats-name');
  return {
    height: rect(row).height,
    open: trigger.getAttribute('aria-expanded') === 'true',
    focused: document.activeElement === trigger,
    focusVisible: trigger.matches(':focus-visible'),
    outlineWidth: triggerStyle.outlineWidth,
    triggerBackground: triggerStyle.backgroundColor,
    triggerBorderWidth: triggerStyle.borderLeftWidth,
    panelHidden: panel.hidden,
    name: name.textContent,
    iconTextCenterDelta: Math.abs(center(rect(icon)) - center(rect(trigger.querySelector('span')))),
    rotation: getComputedStyle(icon).transform,
    nameToValueTopDelta: [...row.cells].slice(1).map(cell => Math.abs(rect(cell).top + parseFloat(getComputedStyle(cell).paddingTop) + 0.5 - rect(name).top)),
    border: [box.borderTopWidth, box.borderRightWidth, box.borderBottomWidth, box.borderLeftWidth],
    background: box.backgroundColor,
    shadow: box.boxShadow,
    overflow: Object.fromEntries(Object.entries({ wrap, content, meta, panel, grid }).filter(([, element]) => element)
      .map(([key, element]) => [key, element.scrollWidth - element.clientWidth])),
    items: [...panel.querySelectorAll('.usage-breakdown__item')].map(item => {
      const [label, value] = item.children;
      return { x: rect(item).x, y: rect(item).y, label: label.textContent, value: value.textContent,
        deltaY: Math.abs(rect(label).top - rect(value).top), gap: rect(value).left - rect(label).right };
    }),
    rate: panel.querySelector('.usage-breakdown__rate')?.textContent ?? null,
  };
}

function assertLayout(metrics, { open, columns = 2 }) {
  const details = JSON.stringify(metrics);
  assert.equal(metrics.open, open, details);
  assert.equal(metrics.panelHidden, !open, details);
  assert.ok(metrics.height >= 52 && metrics.height <= (open ? 156 : 68), details);
  assert.ok(metrics.iconTextCenterDelta <= 2, details);
  assert.equal(metrics.triggerBorderWidth, '0px');
  assert.ok(metrics.nameToValueTopDelta.every(delta => delta <= 1), details);
  assert.ok(Object.values(metrics.overflow).every(pixels => pixels <= 0), details);
  assert.ok(metrics.contrast.every(({ ratio }) => ratio >= 4.5), details);
  if (open) {
    assert.deepEqual(metrics.border, ['0px', '0px', '0px', '1.5px']);
    assert.equal(metrics.background, 'rgba(0, 0, 0, 0)');
    assert.equal(metrics.shadow, 'none');
    assert.equal(metrics.items.length, 4);
    assert.ok(metrics.items.every(item => item.deltaY <= 3 && item.gap >= 0), details);
    assert.equal(new Set(metrics.items.map(item => item.x)).size, columns, details);
    assert.equal(new Set(metrics.items.map(item => item.y)).size, 4 / columns, details);
    assert.equal(metrics.items[0].x, metrics.items[columns].x);
    if (columns === 2) {
      assert.equal(metrics.items[0].y, metrics.items[1].y);
      assert.equal(metrics.items[2].y, metrics.items[3].y);
    }
  } else {
    assert.deepEqual(metrics.items, []);
    assert.equal(metrics.rate, null);
  }
}

test('production Electron usage disclosure in both settings entry points and day detail', { timeout: 120_000 }, async () => {
  const output = await mkdtemp(path.join(tmpdir(), 'peer-usage-stats-'));
  const renderer = path.join(output, 'renderer');
  let app;
  try {
    await build({
      root: desktop,
      configFile: path.join(desktop, 'vite.config.ts'),
      logLevel: 'error',
      build: { outDir: renderer },
    });
    const index = path.join(renderer, 'index.html');
    const launcher = path.join(output, 'main.cjs');
    await writeFile(launcher, `
      const { app, BrowserWindow } = require('electron');
      const createWindow = require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app, BrowserWindow);
      app.commandLine.appendSwitch('force-device-scale-factor', '2');
      app.setPath('userData', ${JSON.stringify(path.join(output, 'profile'))});
      app.whenReady().then(() => createWindow({
        width: 1280, height: 800, useContentSize: true,
        webPreferences: { sandbox: true, contextIsolation: true },
      }).loadFile(${JSON.stringify(index)}));
    `);
    app = await launchElectronTest({ args: [launcher], executablePath: require('electron') });
    const page = await app.firstWindow();
    page.setDefaultTimeout(5_000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    await page.addInitScript(installPreloadFixture);
    const screenshots = process.env.PEER_CRAFT_SCREENSHOTS;
    const metrics = { electron: await app.evaluate(() => process.versions.electron), themes: {} };
    if (screenshots) await mkdir(screenshots, { recursive: true });

    const tables = page.locator('.usage-stats-panel .usage-stats-table');
    const models = tables.first();
    const modelRows = models.locator('tbody tr');
    const [firstRow, secondRow] = [modelRows.nth(0), modelRows.nth(1)];
    const trigger = firstRow.locator('.usage-breakdown__trigger');
    const capture = async name => {
      if (screenshots) await page.screenshot({ path: path.join(screenshots, name), animations: 'disabled', scale: 'css' });
    };
    const measure = async row => ({
      ...await row.evaluate(measureRow),
      contrast: await row.locator('strong, .usage-stats-sub, .usage-breakdown__trigger, dt, dd, small, td:not(:first-child)').evaluateAll(readContrast),
    });
    const stylesheets = () => page.evaluate(() => [...document.styleSheets].flatMap(sheet => sheet.href ? [new URL(sheet.href).pathname.split('/').at(-1)] : []));
    const openSettings = async (theme, entry, lang = 'zh-CN') => {
      const url = pathToFileURL(index);
      url.search = new URLSearchParams({ theme, lang });
      await page.goto(url.href);
      const before = await stylesheets();
      assert.ok(before.some(name => /^index-.*\.css$/.test(name)), JSON.stringify(before));
      assert.ok(!before.some(name => /^SettingsPage-.*\.css$/.test(name)), JSON.stringify(before));
      if (entry === 'sidebar') {
        await page.locator('.bot-usage-button').click();
        const quota = page.locator('.usage-quota-modal');
        await quota.getByRole('button', { name: '预算与统计设置', exact: true }).click();
        await quota.waitFor({ state: 'hidden' });
      } else {
        await page.locator('.bot-settings-button').click();
        await page.locator('.settings-nav-item').getByText(lang === 'en-US' ? 'Usage' : '使用统计', { exact: true }).click();
      }
      await trigger.waitFor();
      await page.evaluate(() => document.fonts.ready);
      const after = await stylesheets();
      assert.ok(after.some(name => /^SettingsPage-.*\.css$/.test(name)), JSON.stringify(after));
      assert.ok(!after.some(name => /^ClassicShellLayout-.*\.css$/.test(name)), JSON.stringify(after));
      return after;
    };
    const awaitRotation = (row, expected) => row.locator('.usage-breakdown__chevron').evaluate(async (icon, rotation) => {
      for (let frame = 0; frame < 30; frame++) {
        if (getComputedStyle(icon).transform === rotation) return;
        await new Promise(requestAnimationFrame);
      }
      throw new Error(`Unexpected chevron transform: ${getComputedStyle(icon).transform}`);
    }, expected);

    for (const [theme, tone, entry] of [['light', 'paper', 'settings'], ['dark', 'obsidian', 'sidebar']]) {
      const css = await openSettings(theme, entry);
      assert.equal(await page.locator('html').getAttribute('data-theme'), theme);
      assert.deepEqual(await page.evaluate(() => [innerWidth, innerHeight, devicePixelRatio]), [1280, 800, 2]);
      assert.equal(await modelRows.count(), 2);
      await models.evaluate(table => table.scrollIntoView({ block: 'center' }));
      const themeMetrics = metrics.themes[tone] = { entry, css, closed: await measure(firstRow), adjacent: await measure(secondRow) };
      assertLayout(themeMetrics.closed, { open: false });
      assertLayout(themeMetrics.adjacent, { open: false });
      assert.equal(themeMetrics.closed.triggerBackground, 'rgba(0, 0, 0, 0)');
      await capture(`${tone}-closed.png`);

      await trigger.focus();
      await page.keyboard.press('Shift+Tab');
      assert.ok(!(await trigger.evaluate(button => button === document.activeElement)));
      await page.keyboard.press('Tab');
      assert.ok(await trigger.evaluate(button => button === document.activeElement));
      await page.keyboard.press('Enter');
      await awaitRotation(firstRow, 'matrix(0, 1, -1, 0, 0, 0)');
      assert.equal(await firstRow.locator('dd').first().getAttribute('title'), '当前单价 $1.25 / 1M tokens');
      themeMetrics.open = await measure(firstRow);
      assertLayout(themeMetrics.open, { open: true });
      assert.equal(themeMetrics.open.focused, true);
      assert.equal(themeMetrics.open.focusVisible, true);
      assert.equal(themeMetrics.open.outlineWidth, '2px');
      assert.deepEqual(themeMetrics.open.items.map(({ label, value }) => [label, value]),
        [['输入', '651,928'], ['输出', '9,035'], ['缓存读', '249,344'], ['缓存写', '2,048']]);
      assert.equal(themeMetrics.open.rate, '平均每百万 tokens · $1.583');
      assert.ok(Math.abs((await measure(secondRow)).height - themeMetrics.adjacent.height) <= 0.05);
      await capture(`${tone}-expanded.png`);

      await page.keyboard.press('Space');
      await awaitRotation(firstRow, 'none');
      themeMetrics.reclosed = await measure(firstRow);
      assertLayout(themeMetrics.reclosed, { open: false });
      assert.ok(Math.abs(themeMetrics.reclosed.height - themeMetrics.closed.height) <= 0.05);
      assert.equal(themeMetrics.reclosed.focused, true);
      assert.equal(await firstRow.locator('dl, dt, dd, small').count(), 0);
      await capture(`${tone}-recollapsed.png`);

      const directoryBefore = await page.evaluate(() => window.usageStatsFixture.readDirectory);
      themeMetrics.fiveCyclesMs = await trigger.evaluate(async button => {
        const panel = document.getElementById(button.getAttribute('aria-controls'));
        const started = performance.now();
        for (let index = 0; index < 10; index++) {
          button.click();
          await new Promise(requestAnimationFrame);
          const open = index % 2 === 0;
          if (panel.hidden === open || Boolean(panel.querySelector('dl')) !== open) {
            throw new Error(`Disclosure did not finish transition ${index + 1}`);
          }
        }
        return performance.now() - started;
      });
      assert.ok(themeMetrics.fiveCyclesMs < 500, JSON.stringify(themeMetrics.fiveCyclesMs));
      assert.equal(await page.evaluate(() => window.usageStatsFixture.readDirectory), directoryBefore);

      await secondRow.locator('.usage-breakdown__trigger').click();
      themeMetrics.unpriced = await measure(secondRow);
      assertLayout(themeMetrics.unpriced, { open: true });
      assert.equal(themeMetrics.unpriced.rate, null);
      assert.deepEqual(themeMetrics.unpriced.items.slice(2).map(item => item.value), ['0', '0']);
      await secondRow.locator('.usage-breakdown__trigger').click();

      const dayCell = page.locator('.usage-heatmap-strip__cell').last();
      await dayCell.click();
      const dialog = page.getByRole('dialog', { name: '当天详情' });
      const dayRow = dialog.locator('tbody tr').first();
      await dayRow.locator('.usage-breakdown__trigger').click();
      await awaitRotation(dayRow, 'matrix(0, 1, -1, 0, 0, 0)');
      themeMetrics.day = await measure(dayRow);
      assertLayout(themeMetrics.day, { open: true });
      assert.deepEqual(themeMetrics.day.items.map(item => item.value), themeMetrics.open.items.map(item => item.value));
      assert.deepEqual(await page.evaluate(() => window.usageStatsFixture.dayRequests), ['2026-12-05']);
      await capture(theme === 'dark' ? 'day-detail-expanded.png' : 'day-detail-paper-expanded.png');
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'detached' });

      await page.evaluate(() => { window.usageStatsFixture.failDay = true; });
      await dayCell.click();
      const dayError = dialog.locator('.settings-status--error');
      await dayError.getByText('Fixture day unavailable').waitFor();
      [themeMetrics.dayErrorContrast] = await dayError.evaluateAll(readContrast);
      assert.ok(themeMetrics.dayErrorContrast.ratio >= 4.5, JSON.stringify(themeMetrics.dayErrorContrast));
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'detached' });
      await page.evaluate(() => { window.usageStatsFixture.failDay = false; });
      await dayCell.click();
      await dayRow.waitFor();
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'detached' });

      await page.getByRole('button', { name: '按角色查看', exact: true }).click();
      for (const table of [tables.nth(1), tables.nth(2)]) {
        const row = table.locator('tbody tr').first();
        const disclosure = row.locator('.usage-breakdown__trigger');
        await disclosure.click();
        assertLayout(await measure(row), { open: true });
        await disclosure.click();
        assertLayout(await measure(row), { open: false });
      }

      await page.evaluate(() => { window.usageStatsFixture.failStats = true; });
      const refresh = page.getByRole('button', { name: '刷新', exact: true });
      await refresh.click();
      const error = page.locator('.settings-status--error').filter({ hasText: 'Fixture stats unavailable' });
      await error.waitFor();
      [themeMetrics.errorContrast] = await error.evaluateAll(readContrast);
      assert.ok(themeMetrics.errorContrast.ratio >= 4.5, JSON.stringify(themeMetrics.errorContrast));
      await page.evaluate(() => { window.usageStatsFixture.failStats = false; });
      await refresh.click();
      await error.waitFor({ state: 'detached' });
    }

    await openSettings('light', 'settings', 'en-US');
    await page.setViewportSize({ width: 640, height: 800 });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const before = await page.evaluate(() => {
      window.usageStatsFixture.holdPricing = true;
      return { directory: window.usageStatsFixture.readDirectory, pricing: window.usageStatsFixture.pricingRequests };
    });
    metrics.narrowClosed = await measure(firstRow);
    assertLayout(metrics.narrowClosed, { open: false });
    await trigger.click();
    await page.waitForFunction(() => window.usageStatsFixture.releasePricing);
    await awaitRotation(firstRow, 'matrix(0, 1, -1, 0, 0, 0)');
    metrics.narrow = await measure(firstRow);
    assertLayout(metrics.narrow, { open: true, columns: 1 });
    assert.equal(await trigger.textContent(), 'Usage breakdown');
    assert.equal(metrics.narrow.rotation, 'matrix(0, 1, -1, 0, 0, 0)');
    await trigger.click();
    await page.evaluate(() => {
      window.usageStatsFixture.releasePricing();
      window.usageStatsFixture.holdPricing = false;
    });
    assertLayout(await measure(firstRow), { open: false });
    assert.deepEqual(await page.evaluate(() => ({
      directory: window.usageStatsFixture.readDirectory, pricing: window.usageStatsFixture.pricingRequests,
    })), { directory: before.directory, pricing: before.pricing + 1 });
    assert.deepEqual(errors, []);
    if (screenshots) await writeFile(path.join(screenshots, 'measurements.json'), JSON.stringify(metrics, null, 2));
  } finally {
    if (app) await app.close();
    await rm(output, { recursive: true, force: true });
  }
});
