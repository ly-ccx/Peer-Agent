import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

// The actual App, BotListShell, SettingsPage and modal run in Electron.
// Only the renderer's preload boundary receives deterministic data.
function installUsageFixture() {
  const params = new URLSearchParams(location.search);
  const view = params.get('view');
  const locale = params.get('lang') || 'zh-CN';
  const alert = view === 'alert';
  const unopted = view === 'unopted';
  const observedAt = new Date().toISOString();
  const reset = minutes => String(Math.floor(Date.now() / 1000 + minutes * 60));
  const fixture = { calls: [], maxChannels: 0, activeChannels: 0, timers: [], hold: false };
  window.usageFixture = fixture;
  const interval = window.setInterval.bind(window);
  const timeout = window.setTimeout.bind(window);
  window.setInterval = (...args) => {
    fixture.timers.push({ mode: 'interval', delay: args[1], caller: new Error().stack?.split('\n')[2] });
    return interval(...args);
  };
  window.setTimeout = (...args) => {
    fixture.timers.push({ mode: 'timeout', delay: args[1], caller: new Error().stack?.split('\n')[2] });
    return timeout(...args);
  };
  localStorage.setItem('peer.projectAgent.botListWidth', '240');
  localStorage.setItem('peer.usage.local-logs', JSON.stringify(unopted ? [] : ['codex', 'claude_code']));
  const settings = { appearance: { mode: params.get('theme'), windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const provider = (name, id, authMethod) => ({
    id, groupId: id, provider: id, channelId: id, name, model: id, enabled: true, apiKeyConfigured: true,
    accountUsageRevision: `renderer-${id}`, authMethod,
  });
  const providers = [
    provider('Codex', 'codex', 'oauth_chatgpt'), provider('Claude Code', 'claude-code', 'api_key'),
    { ...provider('Peer', 'peer', 'api_key'), spendBudget: { enabled: true } },
    provider('DeepSeek', 'deepseek', 'api_key'),
    provider('Test channel', 'empty', 'api_key'),
    { ...provider('DeepSeek', 'deepseek', 'api_key'), id: 'deepseek::second-model' },
  ];
  fixture.rotateCodex = () => {
    providers[0] = { ...providers[0], accountUsageRevision: 'renderer-codex-next' };
  };
  const l1 = {
    source: 'peer', status: 'observed', freshness: 'current', observedAt,
    coverage: { files: 1, scannedBytes: 0, damagedLines: 0, gaps: 0, partial: false },
    page: { rows: [], totals: {}, nextOffset: null },
  };
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };
  const bucket = (tokens, sessions, cost) => ({
    inputTokens: tokens, totalTokens: tokens, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0,
    sessions, observations: sessions * 2, estimatedCostUsd: cost, missingPrices: cost === null ? sessions * 2 : 0,
  });
  const activity = [
    [35,25,12], [22,15,18], [10,0,5], [48,30,62], [30,18,20], [18,12,10], [55,42,28], [40,35,22],
    [62,48,31], [25,20,15], [44,38,24], [78,65,52], [66,54,45], [115,92,148], [52,40,38], [85,72,64],
    [74,60,58], [142,125,380], [96,88,112], [118,105,165], [132,154,228], [70,58,62], [58,44,35], [42,36,24],
    [68,52,48], [92,76,54], [115,98,72], [188,164,95], [240,205,112], [135,118,66],
  ];
  const makeDays = logs => activity.map(([peer, codex, claude], i) => {
    const bySource = { peer: bucket(peer * 8000, Math.max(1, Math.round(peer / 30)), peer * 0.021) };
    if (logs.includes('codex')) bySource.codex = bucket(codex * 8000, Math.round(codex / 38), codex * 0.051);
    if (logs.includes('claude_code')) {
      const cost = i % 4 !== 0 ? claude * 0.032 : null;
      bySource.claude_code = {
        ...bucket(claude * 8000, Math.round(claude / 45), cost),
        estimatedCostUsd: null,
        subscriptionEquivalentByCurrency: cost === null ? {} : { USD: cost },
      };
    }
    const apiActualByCurrency = { USD: bySource.peer.estimatedCostUsd, CNY: peer * 0.063 };
    bySource.peer.apiActualByCurrency = apiActualByCurrency;
    if (bySource.codex?.estimatedCostUsd != null) {
      bySource.codex.subscriptionEquivalentByCurrency = { USD: bySource.codex.estimatedCostUsd };
      bySource.codex.estimatedCostUsd = null;
    }
    const subscriptionCosts = [bySource.codex, bySource.claude_code].flatMap(source =>
      source?.subscriptionEquivalentByCurrency?.USD ?? []);
    const subscriptionEquivalentByCurrency = subscriptionCosts.length
      ? { USD: subscriptionCosts.reduce((sum, amount) => sum + amount, 0) } : {};
    const all = Object.values(bySource);
    return {
      date: new Date(Date.UTC(2026, 10, 6 + i)).toISOString().slice(0, 10),
      totalTokens: all.reduce((sum, item) => sum + item.totalTokens, 0),
      estimatedCostUsd: apiActualByCurrency.USD,
      apiActualByCurrency, subscriptionEquivalentByCurrency,
      costByCurrency: { USD: apiActualByCurrency.USD + (subscriptionEquivalentByCurrency.USD ?? 0), CNY: apiActualByCurrency.CNY },
      sessions: all.reduce((sum, item) => sum + item.sessions, 0),
      observations: all.reduce((sum, item) => sum + item.observations, 0),
      missingPrices: all.reduce((sum, item) => sum + item.missingPrices, 0), bySource,
    };
  });
  const quotas = groupId => {
    const window = (name, remainingPercent, minutes, runtimeKind) => ({
      window: { window: name, remainingPercent, resetsAt: reset(minutes), runtimeKind },
    });
    if (groupId === 'codex') return unopted ? [] : [
      window('weekly', alert ? 14 : 91, 7380, 'codex'), window('5h', alert ? 22 : 84, 138, 'codex'),
    ];
    if (groupId === 'claude-code') return unopted ? [] : [
      window('session', alert ? 36 : 96, 184, 'claude_code'), window('weekly', alert ? 41 : 78, 5940, 'claude_code'),
    ];
    return [];
  };
  const bots = [
    ['fixture-peer', 'Peer', 'circle', 'grey', 'global', '已就绪'],
    ['fixture-dev', 'peer-dev', 'star', 'teal', 'project', 'RC52 列车验证收口中'],
    ['fixture-wendy', 'Wendy Marvell', 'diamond', 'rose', 'project', '容量巡检正常'],
  ].map(([workspaceId, displayName, shape, color, kind, preview]) => ({
    workspaceId, profile: { workspaceId, displayName, kind, avatar: { kind: 'generated', shape, color, variant: 0, neck: 'none' } },
    state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview, lastActiveAt: observedAt,
  }));
  window.peerAgent = new Proxy({
    initialSettings: settings,
    getBootstrap: async () => ({
      availableLocales: ['zh-CN', 'en-US'], capabilities: [], projects: [], llmProviders: providers,
      session: { sessionId: 'fixture', status: 'local_ready', accessLevel: 'full_access', locale },
    }),
    getSettings: async () => settings,
    getShortcutStatus: async () => null,
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({ ok: true, items: bots }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: true, pinned: true, revision: 'fixture' }),
    projectAgentEnsureGlobal: async () => ({ ok: true }),
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, teams: [] }),
    updaterGetStatus: async () => ({
      currentVersion: '0.1.0-rc.52', availableVersion: '0.1.0-rc.53', channel: 'beta', preference: 'auto', enabled: true,
      phase: view === 'install' ? 'downloaded' : view === 'update' ? 'available' : 'idle',
    }),
    llmListProviders: async () => providers,
    usageGetSnapshot: async query => {
      fixture.calls.push(query);
      const group = query.filters?.groupId;
      if (group) {
        fixture.activeChannels++;
        fixture.maxChannels = Math.max(fixture.activeChannels, fixture.maxChannels);
        await new Promise(resolve => timeout(resolve, fixture.hold ? 750 : 24));
        fixture.activeChannels--;
      }
      const { localLogs = [] } = query;
      const windows = quotas(group);
      const l4 = group === 'peer' ? {
        status: 'observed', currency: 'USD',
        warning: alert ? 'local_budget_warning' : null,
        budget: { localBudget: { estimatedSpendUsd: alert ? '86' : '43', effectiveLimitUsd: '100', percentUsed: alert ? 86 : 43, coverage: 'complete' } },
      } : group === 'deepseek' ? {
        status: 'unavailable', vendor: { status: 'observed', balances: [{ currency: 'CNY', total: '186.20' }] },
      } : unavailable;
      return {
        schemaVersion: 1, catalogVersion: '2026-12-05', observedAt, account: null, l1, l2: localLogs.map(source => ({
          source, observation: { ...l1, source },
        })), l3: windows.length ? { status: 'observed', source: 'official_subscription', observedAt, windows } : unavailable,
        l4, interruptions: [],
        ...(query.includeDaily ? { daily: makeDays(localLogs).slice(query.window === 'daily' ? -1 : query.window === '7d' ? -7 : -30) } : {}),
      };
    },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      if (typeof key === 'string' && key.startsWith('on')) return () => () => {};
      return async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
    },
  });
}

function footerMetrics() {
  const footer = document.querySelector('.bot-column-footer');
  const bounds = el => {
    const { x, y, width, height, right } = el.getBoundingClientRect();
    return { x, y, width, height, right, clientWidth: el.clientWidth, scrollWidth: el.scrollWidth, text: el.textContent.trim() };
  };
  return {
    footer: bounds(footer),
    shell: bounds(document.querySelector('.bot-column')),
    settings: bounds(footer.querySelector('.bot-settings-button')),
    usage: bounds(footer.querySelector('.bot-usage-button')),
    version: bounds(footer.querySelector('.bot-version-subtitle')),
    upgrade: footer.querySelector('.bot-upgrade') && bounds(footer.querySelector('.bot-upgrade')),
  };
}

function modalMetrics() {
  const modal = document.querySelector('.usage-quota-modal');
  const body = modal.querySelector('.usage-quota-content');
  const { x, y, width, height } = modal.getBoundingClientRect();
  const border = el => [...['Top', 'Right', 'Bottom', 'Left']].map(side => parseFloat(getComputedStyle(el)[`border${side}Width`]));
  const cards = [...modal.querySelectorAll('.usage-quota-item, .usage-quota-nav-row, .usage-quota-nav-value, .usage-quota-activity, .usage-quota-opt-in')];
  const bar = modal.querySelector('.usage-quota-day span');
  const grid = modal.querySelector('.usage-quota-grid');
  const rim = modal.querySelector('.usage-quota-ring svg:not(.peer-icon)');
  const g = el => getComputedStyle(el);
  const canvas = document.createElement('canvas');
  const draw = canvas.getContext('2d', { willReadFrequently: true });
  function luminance(color) {
    draw.fillStyle = color;
    draw.fillRect(0, 0, 1, 1);
    const linear = [...draw.getImageData(0, 0, 1, 1).data].slice(0, 3).map(channel => {
      const value = channel / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
  }
  const contrast = (text, paper) => {
    const pair = [luminance(text), luminance(paper)].sort((a, b) => b - a);
    return (pair[0] + 0.05) / (pair[1] + 0.05);
  };
  const background = g(modal).backgroundColor;
  const navBackground = g(modal.querySelector('.usage-quota-nav')).backgroundColor;
  return {
    viewport: { width: innerWidth, height: innerHeight }, rect: { x, y, width, height },
    shellBorder: border(modal), radius: g(modal).borderRadius, innerBorders: cards.map(border), paper: background,
    divider: border(modal.querySelector('.usage-quota-divider')),
    rail: modal.querySelector('.usage-quota-nav').getBoundingClientRect().width,
    bodyOverflow: body.scrollHeight - body.clientHeight,
    barHeight: bar?.getBoundingClientRect().height,
    rows: modal.querySelectorAll('.usage-quota-item').length,
    statusHeights: [...modal.querySelectorAll('.usage-quota-item-status')].map(node => node.getBoundingClientRect().height),
    gridColumns: grid && g(grid).gridTemplateColumns,
    ring: rim && { width: rim.getBoundingClientRect().width, height: rim.getBoundingClientRect().height },
    bars: modal.querySelectorAll('.usage-quota-day').length,
    contrast: [
      ...[...modal.querySelectorAll('.usage-quota-header h3, .usage-quota-sync span, .usage-quota-item-status strong, .usage-quota-provenance span')]
        .map(el => contrast(g(el).color, background)),
      ...[...modal.querySelectorAll('.usage-quota-nav-row small, .usage-quota-nav-value, .usage-quota-total > span')]
        .map(el => contrast(g(el).color, navBackground)),
    ],
  };
}

test('Electron checks both Frost themes, quota interactions, footer geometry and request lifetime', { timeout: 120_000 }, async t => {
  // The test window is kept hidden even if an enclosing UI run exports CI.
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.CI = 'false';
  const { page, open } = await openCraftFixture(
    t, "import './renderer/src/main.tsx';", installUsageFixture, { width: 1280, height: 800 },
  );
  await page.setViewportSize({ width: 1280, height: 800 });
  const output = process.env.PEER_CRAFT_SCREENSHOTS;
  if (output) await mkdir(output, { recursive: true });
  const capture = async name => {
    if (!output) return;
    const png = await page.screenshot({ path: path.join(output, name), animations: 'disabled', scale: 'css' });
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [1280, 800]);
  };
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const metrics = {};
  const readIdle = () => ({
    requests: window.usageFixture.calls.length,
    maxChannels: window.usageFixture.maxChannels,
    events: window.usageFixture.timers,
  });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') console.log(message.text()); });
  const trigger = page.locator('.bot-usage-button');
  const modal = page.locator('.usage-quota-modal');
  async function ready(view, theme, locale) {
    await open(view, theme, locale);
    const recovery = page.locator('.peer-recovery-details pre');
    await trigger.or(page.locator('.peer-recovery-details')).waitFor();
    if (await recovery.count()) throw new Error(await recovery.textContent());
    await page.getByText('v0.1.0-rc.52', { exact: true }).waitFor();
    await page.locator(`html[data-theme="${theme}"]`).waitFor();
  }
  const click = locator => locator.evaluate(button => button.click());
  async function show() {
    await click(trigger);
    await modal.waitFor();
    await modal.locator('.usage-quota-refresh:enabled').waitFor();
  }
  async function saveModal(name, expectedRows) {
    await capture(name);
    const dimensions = await page.evaluate(modalMetrics);
    metrics[name] = dimensions;
    assert.equal(dimensions.rect.width, 786);
    assert.equal(dimensions.rect.height, 548);
    assert.equal(dimensions.rect.x + dimensions.rect.width / 2, dimensions.viewport.width / 2);
    assert.equal(dimensions.rect.y + dimensions.rect.height / 2, dimensions.viewport.height / 2);
    assert.deepEqual(dimensions.shellBorder, [1, 1, 1, 1]);
    assert.deepEqual(dimensions.divider, [1, 0, 0, 0]);
    assert.equal(dimensions.rail, 204);
    assert.equal(dimensions.radius, '14px');
    assert.equal(dimensions.rows, expectedRows);
    assert.ok(dimensions.statusHeights.every(height => height <= 18));
    assert.equal(dimensions.bodyOverflow, 0);
    assert.ok(dimensions.innerBorders.flat().every(width => width === 0));
    assert.ok(dimensions.contrast.every(ratio => ratio >= 4.5), JSON.stringify(dimensions.contrast));
    assert.equal(dimensions.bars, 30);
    if (expectedRows) {
      assert.equal(dimensions.gridColumns.split(' ').length, 2);
      assert.ok(dimensions.barHeight >= 2);
      assert.deepEqual(dimensions.ring, { width: 44, height: 44 });
    }
  }

  for (const [theme, suffix] of [['light', 'light'], ['dark', 'dark']]) {
    await ready('overview', theme);
    const closed = await page.evaluate(footerMetrics);
    const closedName = `${theme === 'light' ? '01' : '02'}-shell-footer-${suffix}.png`;
    metrics[closedName] = closed;
    assert.equal(closed.shell.width, 240);
    assert.equal(closed.usage.width, 26);
    assert.equal(await page.locator('.bot-usage-alert').count(), 0);
    assert.equal(await page.evaluate(() => window.usageFixture.calls.length), 0);
    await capture(closedName);
    await show();
    await modal.locator('.usage-quota-balance-total').getByText(/¥186\.20/).waitFor();
    await modal.locator('.usage-quota-nav-row').filter({ hasText: 'Peer 内置引擎' }).getByText(/\$.*¥/).waitFor();
    await modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }).getByText(/≈.*订阅折算/).waitFor();
    await modal.getByText('定价目录 2026-12-05 · models.dev + genai-prices').waitFor();
    await saveModal(`${theme === 'light' ? '01' : '02'}-modal-overview-multi-currency-${suffix}.png`, 6);
    if (theme === 'dark') {
      await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }));
      await modal.getByText('按统一模型目录 API 标价折算（订阅制参考）', { exact: true }).waitFor();
      await click(modal.getByRole('button', { name: '费用', exact: true }));
      await modal.locator('.usage-quota-cost-stack span').first().waitFor();
      await modal.locator('.usage-quota-refresh:enabled').waitFor();
      await saveModal('04-modal-codex-equivalent-dark.png', 2);
    }
  }
  await ready('alert', 'light');
  const baselineStart = await page.evaluate(readIdle);
  await page.waitForTimeout(450);
  const baselineEnd = await page.evaluate(readIdle);
  const baselineTimers = baselineEnd.events.slice(baselineStart.events.length);
  await show();
  await click(modal.getByRole('button', { name: '费用', exact: true }));
  await modal.locator('.usage-quota-day').nth(20).dispatchEvent('pointerover', { pointerType: 'mouse', bubbles: true });
  await modal.getByRole('tooltip').getByText('当日合计').waitFor();
  assert.equal(await page.locator('.bot-usage-alert').count(), 1);
  const tooltip = modal.getByRole('tooltip');
  await tooltip.getByText('API 实耗', { exact: true }).waitFor();
  await tooltip.getByText('订阅折算', { exact: true }).waitFor();
  await tooltip.getByText(/不含 \d+ 条未定价记录/).waitFor();
  assert.match(await tooltip.innerText(), /¥/);
  await saveModal('03-modal-cost-tooltip-light.png', 6);
  await modal.getByRole('combobox', { name: '图表币种' }).selectOption('CNY');
  assert.equal(await modal.locator('[data-cost-basis="subscriptionEquivalentByCurrency"]').count(), 0);
  await modal.evaluate(dialog => dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  await modal.waitFor({ state: 'detached' });
  assert.ok(await trigger.evaluate(button => document.activeElement === button));
  // Let the shared Overlay's exit and focus-restoration work settle.
  await page.waitForTimeout(250);
  const idleStart = await page.evaluate(readIdle);
  await page.waitForTimeout(450);
  const idleEnd = await page.evaluate(readIdle);
  const idleTimers = idleEnd.events.slice(idleStart.events.length);
  assert.equal(idleEnd.requests, idleStart.requests);
  assert.equal(idleEnd.requests, 6, 'one global query and five distinct scoped channel reads');
  assert.equal(idleEnd.maxChannels, 4);
  assert.equal(idleTimers.filter(timer => timer.mode === 'interval').length, 0);
  const baselineCallers = new Set(baselineTimers.map(timer => timer.caller));
  const newTimerCallers = new Map();
  for (const { caller } of idleTimers) {
    if (!baselineCallers.has(caller)) newTimerCallers.set(caller, (newTimerCallers.get(caller) ?? 0) + 1);
  }
  assert.ok([...newTimerCallers.values()].every(count => count === 1), JSON.stringify([...newTimerCallers]));
  metrics.closedIdle = {
    durationMs: 450, newRequests: idleEnd.requests - idleStart.requests, newIntervals: 0,
    timeoutCallers: Array.from(new Set(idleTimers.map(timer => timer.caller))),
    baselineTimeouts: baselineTimers.length, totalTimeouts: idleTimers.length, oneShotTimeoutCallers: [...newTimerCallers],
    maxChannelConcurrency: idleEnd.maxChannels,
  };

  await page.evaluate(() => { window.usageFixture.hold = true; });
  await click(trigger);
  await page.waitForFunction(() => window.usageFixture.activeChannels === 4);
  await click(modal.getByRole('button', { name: '关闭' }));
  await modal.waitFor({ state: 'detached' });
  const closedInFlight = await page.evaluate(readIdle);
  await page.waitForFunction(() => window.usageFixture.activeChannels === 0);
  assert.equal((await page.evaluate(readIdle)).requests, closedInFlight.requests);
  metrics.closedWithReadsPending = { newRequests: 0, queuedFifthChannelDiscarded: true };
  await click(trigger);
  await page.waitForFunction(() => window.usageFixture.activeChannels === 4);
  await page.evaluate(() => window.usageFixture.rotateCodex());
  await modal.locator('.usage-quota-refresh:enabled').waitFor();
  assert.equal(await modal.locator('.usage-quota-item').filter({ hasText: 'Codex' }).count(), 0);
  assert.equal(await modal.locator('.usage-quota-item').filter({ hasText: 'Claude Code' }).count(), 2);
  metrics.changedAccount = { staleCodexWindows: 0, currentClaudeWindows: 2 };

  await ready('unopted', 'dark');
  await show();
  await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }));
  await modal.getByText('尚未开启 Codex 本机日志读取').waitFor();
  await modal.locator('.usage-quota-refresh:enabled').waitFor();
  await saveModal('06-modal-unoptin-dark.png', 0);
  await click(modal.getByRole('button', { name: '开启本机统计' }));
  await modal.getByText('尚未开启 Codex 本机日志读取').waitFor({ state: 'hidden' });
  assert.equal(await page.evaluate(() => localStorage.getItem('peer.usage.local-logs')), '["codex"]');
  await modal.getByRole('combobox').selectOption('7d');
  await page.waitForFunction(() => document.querySelectorAll('.usage-quota-day').length === 7);
  await modal.getByRole('combobox').selectOption('daily');
  await page.waitForFunction(() => document.querySelectorAll('.usage-quota-day').length === 1);
  await click(modal.locator('.usage-quota-refresh:enabled'));
  await page.waitForFunction(() => window.usageFixture.calls.some(query => query.includeDaily && query.refreshSubscription && query.refreshVendor));
  await click(modal.getByRole('button', { name: '预算与统计设置' }));
  await modal.waitFor({ state: 'detached' });
  await click(page.getByRole('button', { name: '数据源', exact: true }));
  await page.getByRole('switch', { name: 'Codex 本机日志' }).waitFor();
  assert.equal(await page.getByRole('switch', { name: 'Codex 本机日志' }).getAttribute('aria-checked'), 'true');
  await click(page.getByRole('switch', { name: 'Codex 本机日志' }));
  assert.equal(await page.evaluate(() => localStorage.getItem('peer.usage.local-logs')), '[]');

  for (const locale of ['zh-CN', 'en-US']) {
    for (const [view, theme] of [['update', 'light'], ['install', 'light'], ['update', 'dark'], ['install', 'dark']]) {
      await ready(view, theme, locale);
      await page.locator('.bot-upgrade').waitFor();
      await page.evaluate(() => document.fonts.ready);
      const footer = await page.evaluate(footerMetrics);
      const name = `${view}-240-${locale}${theme === 'dark' ? '-dark' : ''}`;
      metrics[name] = footer;
      const details = JSON.stringify({ view, theme, locale, ...footer });
      assert.ok(footer.version.right <= footer.upgrade.x, details);
      assert.ok(footer.version.scrollWidth <= footer.version.clientWidth, details);
      assert.ok(footer.upgrade.right <= footer.footer.right, details);
      await capture(`${name}.png`);
    }
  }
  metrics.pageErrors = errors;
  if (process.env.PEER_CRAFT_SCREENSHOTS) {
    await writeFile(path.join(process.env.PEER_CRAFT_SCREENSHOTS, 'measurements.json'), JSON.stringify(metrics, null, 2));
  }
  assert.deepEqual(errors, []);
});
