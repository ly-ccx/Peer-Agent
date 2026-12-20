import assert from 'node:assert/strict';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));

// Inject the preload boundary into the production renderer with normalized
// Core receipts. The fixture honors the query so all surface regions can be checked.
function installPreloadFixture() {
  const params = new URLSearchParams(location.search);
  const locale = params.get('lang') || 'zh-CN';
  const settings = { locale, appearance: { mode: params.get('theme'), windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const observedAt = new Date().toISOString();
  const providers = [
    { id: 'openrouter::sonnet', groupId: 'openrouter', channelId: 'openrouter', name: 'OpenRouter', model: 'claude-sonnet-4.6', spendBudget: { enabled: true }, inputPrice: 3 },
    { id: 'minimax::m4', groupId: 'minimax', channelId: 'minimax-cn', name: 'MiniMax 官方', model: 'MiniMax M4', currency: 'CNY', inputPrice: 2 },
    { id: 'deepseek::v3', groupId: 'deepseek', channelId: 'deepseek', name: 'DeepSeek 官方', model: 'DeepSeek V3.2', currency: 'CNY' },
    { id: 'codex::sol', groupId: 'codex', channelId: 'codex', name: 'Codex CLI', model: 'gpt-6.2-sol', authMethod: 'oauth_chatgpt' },
  ].map(row => ({ enabled: true, apiKeyConfigured: true, accountUsageRevision: 'fixture-' + row.groupId, authMethod: 'api_key', ...row }));
  const bot = (workspaceId, displayName, kind) => ({
    workspaceId, profile: { workspaceId, displayName, kind, avatar: { kind: 'generated', shape: 'circle', color: 'grey', variant: 0, neck: 'none' } },
    state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview: '', lastActiveAt: observedAt,
  });
  const bots = [bot('fixture-peer', 'Peer', 'global'), bot('fixture-coding', '前端工坊', 'workspace')];
  const observations = [
    { key: 'gpt-6.2-sol', groupId: null, runtimeKind: 'codex', subscription: true, bot: 'fixture-peer', role: 'session_worker', usd: 0, cny: 0, ref: 19.40, tokens: 31_400_000, count: 168 },
    { key: 'claude-sonnet-4.6', groupId: 'openrouter', runtimeKind: 'peer', bot: 'fixture-coding', role: 'project_agent', usd: 14.82, cny: 0, ref: 0, tokens: 21_200_000, count: 112 },
    { key: 'MiniMax M4', groupId: 'minimax', runtimeKind: 'peer', bot: 'fixture-coding', role: 'project_agent', usd: 0, cny: 18.20, ref: 0, tokens: 10_400_000, count: 74 },
    { key: 'DeepSeek V3.2', groupId: 'deepseek', runtimeKind: 'peer', bot: 'fixture-peer', role: 'verifier', usd: 0, cny: 10.40, ref: 0, tokens: 5_400_000, count: 28 },
  ];
  const budget = {
    config: { enabled: true, monthlyLimitUsd: '50' }, revision: 'budget-current',
    localBudget: { estimatedSpendUsd: '14.82', effectiveLimitUsd: '50.00', percentUsed: 29.64,
      coverage: 'complete', periodKey: '2026-12', scopeLabel: 'current_group', sourceKind: 'local_only',
      nextResetAtUtc: '2027-01-01T08:00:00Z', resetTimezone: 'America/Los_Angeles' },
  };
  const totals = rows => {
    const sum = key => rows.reduce((total, row) => total + row[key], 0);
    const inputTokens = Math.round(sum('tokens') * .24);
    const outputTokens = Math.round(sum('tokens') * .02);
    const cacheWriteTokens = Math.round(sum('tokens') * .015);
    const cacheReadTokens = sum('tokens') - inputTokens - outputTokens - cacheWriteTokens;
    return {
      inputTokens, outputTokens, cacheReadTokens, cacheWriteTokens, totalTokens: sum('tokens'),
      observations: sum('count'), sessions: rows.length * 11, turns: sum('count'), providerRequestCount: sum('count'),
      unknownRequestCounts: 0, missingPrices: 0,
      apiActualByCurrency: { ...(sum('usd') > 0 && { USD: sum('usd') }), ...(sum('cny') > 0 && { CNY: sum('cny') }) },
      subscriptionEquivalentByCurrency: sum('ref') ? { USD: sum('ref') } : {},
    };
  };
  const group = (rows, by) => [...new Set(rows.map(row => row[by]))].map(key => ({
    key, groupId: null, runtimeKind: null, subscription: false, ...totals(rows.filter(row => row[by] === key)),
  }));
  const fixture = { calls: [], fail: false, legacyReads: 0 };
  window.usageStatsFixture = fixture;
  const unavailable = { status: 'unavailable', freshness: 'unavailable', missingReason: 'refresh_not_requested' };
  const subscribe = () => () => {};
  const unsupported = async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
  for (const key of ['usageGetStats', 'usageGetDaily', 'usageGetDay']) {
    fixture[key] = async () => { fixture.legacyReads++; throw new Error('Legacy statistics were queried'); };
  }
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
    projectAgentList: async () => ({ ok: true, items: bots }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: true, pinned: true, revision: 'fixture' }),
    projectAgentEnsureGlobal: async () => ({ ok: true }),
    updaterGetStatus: async () => ({
      currentVersion: '0.1.0-rc.52', channel: 'beta', preference: 'auto', enabled: true, phase: 'idle',
    }),
    llmListProviders: async () => providers,
    usageGetChannelBudget: async ({ groupId }) => groupId === 'openrouter' ? budget : { revision: 'unset' },
    usageGetStats: fixture.usageGetStats,
    usageGetDaily: fixture.usageGetDaily,
    usageGetDay: fixture.usageGetDay,
    usageGetSnapshot: async ({ includeDaily, includeActivity, activityInterval, filters, localLogs, window, refreshSubscription, refreshVendor }) => {
      fixture.calls.push({ includeActivity, filters, localLogs, window, refreshSubscription, refreshVendor });
      if (fixture.fail && includeActivity) throw new Error('Fixture statistics unavailable');
      const rows = observations.filter(row => (row.runtimeKind !== 'codex' || localLogs?.includes('codex'))
        && (!filters?.runtimeKind || row.runtimeKind === filters.runtimeKind)
        && (!filters?.groupId || row.groupId === filters.groupId)
        && (!filters?.botId || row.bot === filters.botId)
        && (window !== '5h' || row.groupId === 'openrouter'));
      const interval = activityInterval ?? (window === '5h' || window === 'daily' ? 'hour' : 'day');
      const all = totals(rows);
      const ratios = [.11, .16, .09, .2, .14, .19, .11];
      const periods = interval === 'hour' ? ['2026-12-06T12:00:00+08:00', '2026-12-06T13:00:00+08:00', '2026-12-06T14:00:00+08:00']
        : ratios.map((_, index) => index ? '2026-12-0' + index : '2026-11-30');
      const trend = periods.map((period, index) => ({
        period, ...totals(rows.map(row => {
          const factor = interval === 'hour' ? [0, .45, .55][index] : ratios[index];
          return { ...row, usd: row.usd * factor, cny: row.cny * factor, ref: row.ref * factor,
            tokens: Math.round(row.tokens * factor), count: Math.round(row.count * factor) };
        })),
      }));
      const layer = (source, entries) => ({ source, status: 'observed', freshness: 'current',
        coverage: { files: 3, scannedBytes: 8400, damagedLines: 0, gaps: 0, partial: false }, page: { rows: [], totals: totals(entries), nextOffset: null } });
      const set = filters?.groupId;
      const windows = refreshSubscription && set === 'codex' ? { status: 'observed', observedAt, windows:
        [{ window: { window: '5h', remainingPercent: 82 } }, { window: { window: 'weekly', remainingPercent: 66 } }] } : unavailable;
      const balances = { openrouter: ['USD', '38.40'], minimax: ['CNY', '142.80'], deepseek: ['CNY', '86.50'] };
      const vendor = refreshVendor && balances[set] ? { status: 'observed', balances: [{ currency: balances[set][0], total: balances[set][1] }] } : undefined;
      return {
        schemaVersion: 1, catalogVersion: '2026-12-05', observedAt,
        account: set ? { accountScope: set, accountUsageRevision: 'fixture-' + set } : null,
        l1: layer('peer', rows.filter(row => row.runtimeKind === 'peer')),
        l2: localLogs?.includes('codex') ? [{ source: 'codex', observation: layer('codex', rows.filter(row => row.runtimeKind === 'codex')) }] : [],
        l3: windows, l4: { status: set === 'openrouter' ? 'observed' : 'unavailable', ...(set === 'openrouter' && { budget }), vendor },
        interruptions: [],
        ...(includeDaily ? { daily: [] } : {}),
        ...(includeActivity ? { activity: { totals: all, trend, interval, unverifiedLocal: {},
          byModel: rows.map(row => ({ ...row, ...totals([row]) })), byRuntime: group(rows, 'runtimeKind'),
          byBot: group(rows, 'bot'), byRole: group(rows, 'role'), byChannel: group(rows, 'groupId') } } : {}),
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

async function buildCopyFixture(output) {
  const entryId = '\0peer-copy-tooltip.tsx';
  const component = `
    import React from 'react';
    import {createRoot} from 'react-dom/client';
    import {createI18n} from '@peer-agent/i18n';
    import {MessageActionBar} from './renderer/src/project-agent/conversation/MessageActionBar.tsx';
    import './renderer/src/styles.css';
    document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme');
    createRoot(document.getElementById('root')).render(React.createElement('main', {
      className:'bot-convo', style:{padding:40,width:600,background:'var(--paper-sheet)'}},
      React.createElement('article', {className:'bot-assistant'},
        React.createElement('p', {}, '已核对本周用量与渠道余额。'),
        React.createElement(MessageActionBar, {i18n:createI18n('zh-CN'), content:'已核对本周用量与渠道余额。', latest:true, onQuote:()=>{}}))));
  `;
  await build({ root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-message-copy-fixture', enforce: 'pre', resolveId(id, importer) {
      if (id === entryId) return entryId;
      if (importer === entryId && id.startsWith('./')) return path.resolve(desktop, id);
    }, load(id) { if (id === entryId) return component; } }],
    build: { outDir: output, manifest: true, cssCodeSplit: false, rollupOptions: {
      input: entryId, output: { entryFileNames: 'fixture.js', format: 'iife', inlineDynamicImports: true },
    } },
  });
  const manifest = JSON.parse(await readFile(path.join(output, '.vite', 'manifest.json'), 'utf8'));
  const css = Object.values(manifest).filter(item => item.file.endsWith('.css')).map(item => `<link rel="stylesheet" href="./${item.file}">`).join('');
  await writeFile(path.join(output, 'index.html'), `<!doctype html><html><meta charset="utf-8">${css}<body><div id="root"></div><script src="./fixture.js"></script></body></html>`);
}

function searchMetrics() {
  const search = document.querySelector('.settings-nav-search');
  const nav = search.closest('.settings-nav');
  const rows = [...nav.querySelectorAll('.settings-nav-item')];
  const box = search.getBoundingClientRect();
  const style = getComputedStyle(search);
  return {
    viewport: [innerWidth, innerHeight, devicePixelRatio], searchHeight: box.height, searchWidth: box.width,
    edgeError: Math.max(...rows.map(row => Math.max(Math.abs(row.getBoundingClientRect().left - box.left), Math.abs(row.getBoundingClientRect().right - box.right)))),
    border: style.borderTopColor, radius: style.borderTopLeftRadius, background: style.backgroundColor,
    appearance: getComputedStyle(search.querySelector('input')).appearance,
    rowHeights: rows.map(row => row.getBoundingClientRect().height),
    shrink: [search, nav.querySelector('.settings-nav-header'), nav.querySelector('.settings-nav-list'), ...nav.querySelectorAll('.settings-nav-group'), ...rows]
      .map(node => getComputedStyle(node).flexShrink),
    navHeight: nav.clientHeight, navScrollHeight: nav.scrollHeight,
  };
}

function modelMetrics(row) {
  const name = row.querySelector('.usage-model-name');
  const open = row.querySelector('.usage-breakdown__trigger').getAttribute('aria-expanded') === 'true';
  const breakdown = row.querySelector('.usage-breakdown__panel');
  const style = breakdown && getComputedStyle(breakdown);
  return { height: row.getBoundingClientRect().height, open, nameWidth: name.clientWidth,
    guide: style?.borderLeftWidth, borders: [style?.borderTopWidth, style?.borderRightWidth, style?.borderBottomWidth],
    background: style?.backgroundColor, shadow: style?.boxShadow,
    columns: new Set([...row.querySelectorAll('dl > div')].map(cell => cell.getBoundingClientRect().x)).size,
    quantities: [...row.querySelectorAll('dd')].map(cell => cell.textContent),
  };
}

test('real hidden Electron renders one filtered usage view, stable settings search and copy tooltip', { timeout: 180_000 }, async () => {
  const output = await mkdtemp(path.join(tmpdir(), 'peer-usage-stats-'));
  const renderer = path.join(output, 'renderer');
  const copy = path.join(output, 'copy');
  let app;
  try {
    await build({ root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error', build: { outDir: renderer } });
    await buildCopyFixture(copy);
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
    page.setDefaultTimeout(8_000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.addInitScript(installPreloadFixture);
    const screenshots = process.env.PEER_CRAFT_SCREENSHOTS;
    if (screenshots) await mkdir(screenshots, { recursive: true });
    const capture = async (name, clip) => {
      if (screenshots) await page.screenshot({ path: path.join(screenshots, name + '.png'), animations: 'disabled', scale: 'device', clip });
    };
    const metrics = {
      electron: await app.evaluate(() => process.versions.electron),
      windowVisible: await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(window => window.isVisible())),
      themes: {},
    };
    if (process.env.CI !== 'true' && process.env.PEER_ELECTRON_SHOW_WINDOW !== '1') assert.equal(metrics.windowVisible, false);
    const click = locator => locator.evaluate(button => button.click());
    const cdp = await page.context().newCDPSession(page);
    const viewport = height => cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 1280, height, deviceScaleFactor: 2, mobile: false,
    });
    for (const theme of ['light', 'dark']) {
      await viewport(960);
      const url = pathToFileURL(index);
      url.searchParams.set('theme', theme);
      await page.goto(url.href);
      await page.locator('.bot-settings-button').waitFor();
      await click(page.locator('.bot-settings-button'));
      await click(page.locator('.settings-nav-item').getByText('使用统计', { exact: true }));
      const pageBody = page.locator('.usage-settings');
      await pageBody.waitFor();
      assert.equal(await page.locator('html').getAttribute('data-theme'), theme);
      const period = label => pageBody.getByRole('button', { name: label, exact: true });
      const sources = period('数据源');
      assert.equal(await period('本周').getAttribute('aria-pressed'), 'true');
      await click(sources);
      const log = pageBody.getByRole('switch', { name: 'Codex 本机日志' });
      if (await log.getAttribute('aria-checked') === 'false') await click(log);
      await pageBody.getByText('gpt-6.2-sol', { exact: true }).waitFor();
      await click(period('立即刷新'));
      await period('立即刷新').waitFor();
      await page.keyboard.press('Escape');
      await pageBody.locator('.usage-sources-popover').waitFor({ state: 'hidden' });
      await page.evaluate(() => document.fonts.ready);

      const summary = pageBody.locator('[data-usage-spend]');
      assert.match(await summary.textContent(), /\$14\.82/);
      assert.match(await summary.textContent(), /[¥￥]28\.60/);
      assert.match(await pageBody.locator('.usage-summary').textContent(), /19\.40/);
      assert.equal(await pageBody.locator('table').count(), 1);
      const modelRows = pageBody.locator('.usage-stats-table tbody tr');
      assert.equal(await modelRows.count(), 4);
      const first = modelRows.first();
      const themeMetrics = (metrics.themes[theme] = { closed: await first.evaluate(modelMetrics) });
      assert.ok(themeMetrics.closed.height <= 68);
      const disclosure = first.locator('.usage-breakdown__trigger');
      await disclosure.focus();
      await page.keyboard.press('Enter');
      await page.waitForFunction(() => document.querySelector('.usage-stats-name .llm-settings-disclosure')?.dataset.settled === 'true');
      themeMetrics.expanded = await first.evaluate(modelMetrics);
      assert.ok(themeMetrics.expanded.height <= 156 && themeMetrics.expanded.height > themeMetrics.closed.height);
      assert.equal(themeMetrics.expanded.columns, 4);
      assert.equal(themeMetrics.expanded.guide, '1.5px');
      assert.deepEqual(themeMetrics.expanded.borders, ['0px', '0px', '0px']);
      assert.equal(themeMetrics.expanded.background, 'rgba(0, 0, 0, 0)');
      assert.equal(themeMetrics.expanded.shadow, 'none');
      assert.deepEqual(themeMetrics.expanded.quantities, ['7,536,000', '628,000', '22,765,000', '471,000']);
      await disclosure.evaluate(button => button.blur());
      await capture(`usage-redesign-model-${theme}`);

      const tabs = name => pageBody.getByRole('tab', { name, exact: true });
      await click(tabs('按引擎与配额'));
      await pageBody.getByText('18%', { exact: true }).first().waitFor();
      await sources.click();
      await pageBody.locator('.usage-sources-popover').waitFor();
      await capture(`usage-redesign-engine-channel-${theme}`);
      await page.keyboard.press('Escape');
      assert.equal(await sources.getAttribute('aria-expanded'), 'false');
      await click(tabs('按渠道与预算'));
      assert.equal(await pageBody.locator('.usage-account-table tbody tr').count(), 4);
      await pageBody.getByText(/本月已用.*月度预算/).first().waitFor();
      await click(pageBody.getByRole('button', { name: '调整预算', exact: true }).first());
      const budgetDialog = page.getByRole('dialog', { name: '月度支出预算' });
      await budgetDialog.waitFor();
      await page.keyboard.press('Escape');
      await budgetDialog.waitFor({ state: 'hidden' });
      await pageBody.getByText(/38\.40/).waitFor();

      await click(tabs('按模型'));
      await click(period('5h'));
      await page.waitForFunction(() => document.querySelectorAll('.usage-stats-table tbody tr').length === 1);
      assert.doesNotMatch(await summary.textContent(), /[¥￥]/);
      assert.match(await pageBody.locator('[data-usage-readout]').textContent(), /14:00/);
      assert.equal(await pageBody.locator('.usage-bars button').count(), 3);
      await click(period('本周'));
      await page.waitForFunction(() => document.querySelectorAll('.usage-stats-table tbody tr').length === 4);
      await click(pageBody.getByRole('button', { name: '执行引擎', exact: true }));
      await click(page.getByRole('option', { name: 'Codex CLI' }));
      await page.waitForFunction(() => document.querySelectorAll('.usage-stats-table tbody tr').length === 1);
      assert.equal((await summary.textContent()).trim(), '—');
      assert.match(await pageBody.locator('[data-usage-readout]').textContent(), /订阅参考/);
      assert.equal(await page.evaluate(() => window.usageStatsFixture.legacyReads), 0);
      await click(pageBody.getByRole('button', { name: '同事', exact: true }));
      await click(page.getByRole('option', { name: '前端工坊' }));
      await page.waitForFunction(() => !document.querySelector('.usage-stats-table tbody tr'));
      await click(pageBody.getByRole('button', { name: '同事', exact: true }));
      await click(page.getByRole('option', { name: '全部同事' }));
      await modelRows.first().waitFor();
      await click(period('技术诊断'));
      await pageBody.getByText('L1 · Peer · observed', { exact: true }).waitFor();
      await click(period('热力图'));
      assert.equal(await pageBody.locator('.usage-heatmap button').count(), 7);
      await click(period('当日明细'));
      const dayDetail = page.getByRole('dialog', { name: '当日明细' });
      await dayDetail.locator('.usage-stats-table tbody tr').first().waitFor();
      assert.equal(await dayDetail.locator('.usage-bars button').count(), 3);
      assert.ok(await page.evaluate(() => window.usageStatsFixture.calls.some(query => query.filters?.from && query.filters?.runtimeKind === 'codex')));
      await page.keyboard.press('Escape');
      await dayDetail.waitFor({ state: 'hidden' });
      await page.evaluate(() => { window.usageStatsFixture.fail = true; });
      await click(period('刷新'));
      await pageBody.getByText(/Fixture statistics unavailable/).waitFor();
      await page.evaluate(() => { window.usageStatsFixture.fail = false; });
      await click(period('刷新'));
      await pageBody.getByText(/Fixture statistics unavailable/).waitFor({ state: 'hidden' });
      await modelRows.first().waitFor();

      await viewport(720);
      await click(page.locator('.settings-nav-item').getByText('通用', { exact: true }));
      const search = page.getByRole('searchbox', { name: '搜索设置…' });
      await search.fill('git');
      assert.equal(await page.locator('.settings-nav-item').count(), 1);
      await click(page.getByRole('button', { name: '清空搜索' }));
      assert.equal(await search.inputValue(), '');
      assert.equal(await search.evaluate(node => node === document.activeElement), true);
      await search.evaluate(node => node.blur());
      await page.mouse.move(750, 710);
      await page.waitForFunction(() => getComputedStyle(document.querySelector('.settings-nav-search')).borderTopColor === 'rgba(0, 0, 0, 0)');
      themeMetrics.search = await page.evaluate(searchMetrics);
      assert.deepEqual(themeMetrics.search.viewport, [1280, 720, 2]);
      assert.equal(themeMetrics.search.searchHeight, 34);
      assert.ok(themeMetrics.search.edgeError <= 1);
      assert.equal(themeMetrics.search.border, 'rgba(0, 0, 0, 0)');
      assert.equal(themeMetrics.search.radius, '10px');
      assert.equal(themeMetrics.search.appearance, 'none');
      assert.ok(themeMetrics.search.rowHeights.every(value => value >= 34));
      assert.ok(themeMetrics.search.shrink.every(value => value === '0'));
      const sidebar = await page.locator('.settings-nav').boundingBox();
      await capture(`settings-sidebar-search-zoom-${theme}`, sidebar);

      await viewport(535);
      const short = await page.evaluate(searchMetrics);
      assert.ok(short.navScrollHeight > short.navHeight, JSON.stringify(short));
      assert.deepEqual(short.rowHeights, themeMetrics.search.rowHeights);
      assert.equal(short.searchHeight, 34);
      themeMetrics.overflowAt535 = short.navScrollHeight - short.navHeight;

      const copyUrl = pathToFileURL(path.join(copy, 'index.html'));
      copyUrl.searchParams.set('theme', theme);
      await page.goto(copyUrl.href);
      const copyButton = page.locator('.bot-message-action-copy');
      await copyButton.hover();
      await page.waitForFunction(() => getComputedStyle(document.querySelector('.bot-message-action-copy'), '::after').opacity === '1');
      themeMetrics.tooltip = await copyButton.evaluate(node => ({
        content: getComputedStyle(node, '::after').content, opacity: getComputedStyle(node, '::after').opacity,
        width: getComputedStyle(node, '::after').width, title: node.getAttribute('title'),
      }));
      assert.equal(themeMetrics.tooltip.content, '"复制内容"');
      assert.equal(themeMetrics.tooltip.title, null);
      await capture(`message-copy-tooltip-${theme}`, { x: 20, y: 20, width: 470, height: 155 });
      await copyButton.evaluate(node => node.setAttribute('data-tip', ''));
      assert.equal(await copyButton.evaluate(node => getComputedStyle(node, '::after').content), 'none');
    }
    if (screenshots) await writeFile(path.join(screenshots, 'measurements.json'), JSON.stringify(metrics, null, 2) + '\n');
    assert.deepEqual(errors, []);
  } finally {
    await app?.close();
    await rm(output, { recursive: true, force: true });
  }
});
