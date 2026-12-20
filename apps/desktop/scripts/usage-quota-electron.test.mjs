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
  const noBudget = view === 'no-budget';
  const quota9 = view?.startsWith('quota-');
  const holdLocal = view === 'quota-loading';
  const holdTimeout = view === 'quota-timeout';
  const observedAt = new Date().toISOString();
  const reset = minutes => String(Math.floor(Date.now() / 1000 + minutes * 60));
  const fixture = { workspaceReads: 0, calls: [], maxChannels: 0, activeChannels: 0, timers: [], hold: false };
  window.usageFixture = fixture;
  const clock = Date.now.bind(Date);
  let offset = 0;
  Date.now = () => clock() + offset;
  fixture.expireCache = () => { offset += 61_000; };
  fixture.timeoutGrok = holdTimeout;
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
  // The no-budget view needs a successful account read with no active
  // quota. An OAuth provider without observed windows is a failed read.
  const providers = noBudget ? [
    { ...provider('OpenRouter', 'peer', 'api_key'), spendBudget: { enabled: false } },
  ] : quota9 ? [
    provider('DeepSeek', 'deepseek', 'api_key'),
    provider('GLM Coding Plan', 'glm-coding-plan-cn', 'api_key'),
    provider('OpenCode Go', 'opencode-go', 'api_key'),
    provider('Google AI', 'google-ai', 'api_key'),
    provider('Codex', 'codex', 'oauth_chatgpt'),
    provider('OpenAI API', 'openai', 'api_key'),
    provider('Grok', 'grok', 'oauth_grok'),
  ] : [
    provider('Codex', 'codex', 'oauth_chatgpt'), provider('Claude Code', 'claude-code', 'api_key'),
    { ...provider('OpenRouter', 'peer', 'api_key'), spendBudget: { enabled: true } },
    provider('DeepSeek', 'deepseek', 'api_key'),
    provider('Test channel', 'empty', 'api_key'),
    { ...provider('DeepSeek', 'deepseek', 'api_key'), id: 'deepseek::second-model' },
  ];
  fixture.rotateCodex = () => {
    const index = providers.findIndex(provider => provider.id === 'codex');
    providers[index] = { ...providers[index], accountUsageRevision: 'renderer-codex-next' };
  };
  const l1 = {
    source: 'peer', status: 'observed', freshness: 'current', observedAt,
    coverage: { files: 1, scannedBytes: 0, damagedLines: 918, gaps: 0, partial: true },
    page: { rows: [], totals: {}, nextOffset: null },
  };
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };
  const bucket = (tokens, sessions, cost) => ({
    inputTokens: tokens * 0.2, totalTokens: tokens, outputTokens: tokens * 0.15, cacheReadTokens: tokens * 0.65, cacheWriteTokens: 0,
    sessions, observations: sessions * 2, estimatedCostUsd: cost, missingPrices: cost === null ? sessions * 2 : 0,
  });
  const activity = [
    [35,25,12], [22,15,18], [10,0,5], [48,30,62], [30,18,20], [18,12,10], [55,42,28], [40,35,22],
    [62,48,31], [25,20,15], [44,38,24], [78,65,52], [66,54,45], [115,92,148], [52,40,38], [85,72,64],
    [74,60,58], [142,125,380], [96,88,112], [118,105,165], [132,154,228], [70,58,62], [58,44,35], [42,36,24],
    [68,52,48], [92,76,54], [115,98,72], [188,164,95], [240,205,112], [135,118,66],
  ];
  const makeDays = logs => activity.map(([peer, codex, claude], i) => {
    const bySource = { peer: bucket(peer * 280000, Math.max(1, Math.round(peer / 30)), peer * 0.021) };
    if (logs.includes('codex')) bySource.codex = bucket(codex * 420000, Math.round(codex / 38), codex * 0.051);
    if (logs.includes('claude_code')) {
      const cost = i % 4 !== 0 ? claude * 0.032 : null;
      bySource.claude_code = {
        ...bucket(claude * 110000, Math.round(claude / 45), cost),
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
      date: new Date(Date.UTC(2026, 10, 7 + i)).toISOString().slice(0, 10),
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
    if (quota9 && groupId === 'codex') return [window('5h', 0, 194, 'codex')];
    if (groupId === 'codex') return unopted ? [] : [
      window('5h', alert ? 22 : 82, 194, 'codex'), window('weekly', alert ? 14 : 91, 7380, 'codex'),
    ];
    if (groupId === 'claude-code') return unopted ? [] : [
      window('session', alert ? 36 : 96, 184, 'claude_code'), window('weekly', alert ? 41 : 78, 5940, 'claude_code'),
    ];
    if (groupId === 'grok') return [window('monthly', 96, 3840)];
    if (groupId === 'glm-coding-plan-cn') return [
      window('计划请求', 100, 194), window('计划 Token', 98, 3160),
    ];
    if (groupId === 'opencode-go') return [
      { id: '5h', remainingPercent: 84, reset: reset(194) },
      { id: 'weekly', remainingPercent: 37, reset: reset(1380) },
      { id: 'monthly', remainingPercent: 66, reset: reset(7380) },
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
  // contextBridge exposes stable methods. A fresh subscribe function on
  // every property read would re-run useWorkspaceRead after each response.
  const subscribe = () => () => {};
  window.peerAgent = new Proxy({
    initialSettings: settings,
    getBootstrap: async () => ({
      availableLocales: ['zh-CN', 'en-US'], capabilities: [], projects: [], llmProviders: providers.map(item => ({ ...item })),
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
    projectAgentWorkspaceRequest: async () => {
      fixture.workspaceReads++;
      return { ok: true, items: [], states: [], snapshots: [] };
    },
    projectAgentBotTeamsGet: async () => ({ ok: true, teams: [] }),
    updaterGetStatus: async () => ({
      currentVersion: '0.1.0-rc.52', availableVersion: '0.1.0-rc.53', channel: 'beta', preference: 'auto', enabled: true,
      phase: view === 'install' ? 'downloaded' : view === 'update' ? 'available' : 'idle',
    }),
    llmListProviders: async () => providers.map(item => ({ ...item })),
    usageGetSnapshot: async query => {
      fixture.calls.push(query);
      const group = query.filters?.groupId;
      if (holdLocal) await new Promise(resolve => {
        fixture.releaseLoading = [...(fixture.releaseLoading ?? []), resolve];
      });
      if (!group && fixture.failNextGlobal) {
        fixture.failNextGlobal = false;
        throw new Error('temporary usage read failure');
      }
      if (group) {
        fixture.activeChannels++;
        fixture.maxChannels = Math.max(fixture.activeChannels, fixture.maxChannels);
        await new Promise(resolve => timeout(resolve, group === 'grok' && fixture.timeoutGrok ? 1000 : fixture.hold ? 750 : 24));
        fixture.activeChannels--;
      }
      const { localLogs = [] } = query;
      const windows = quotas(group);
      const failing = group === 'grok' && fixture.timeoutGrok;
      const l4 = group === 'peer' && !noBudget ? {
        status: 'observed', currency: 'USD',
        warning: alert ? 'local_budget_warning' : null,
        budget: { localBudget: { estimatedSpendUsd: alert ? '43' : '14.82', effectiveLimitUsd: '50', percentUsed: alert ? 86 : 29.64, coverage: 'complete' } },
      } : group === 'deepseek' ? {
        status: 'unavailable', vendor: { status: 'observed', balances: [{ currency: 'CNY', total: '186.20' }] },
      } : group ? { ...unavailable, vendor: { ...unavailable, missingReason: 'endpoint_not_supported' } } : unavailable;
      return {
        schemaVersion: 1, catalogVersion: '2026-12-05', observedAt, account: null, l1, l2: localLogs.map(source => ({
          source, observation: { ...l1, source },
        })), l3: failing ? { ...unavailable, missingReason: 'timeout' }
          : windows.length ? { status: 'observed', source: group === 'opencode-go' ? 'official_api' : 'official_subscription', observedAt, windows } : unavailable,
        l4, interruptions: [],
        ...(query.includeDaily ? { daily: makeDays(localLogs).slice(query.window === 'daily' ? -1 : query.window === '7d' ? -7 : -30) } : {}),
      };
    },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['botBus', 'resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      if (typeof key === 'string' && key.startsWith('on')) return subscribe;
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
  const grid = modal.querySelector('.usage-quota-grid');
  const chart = modal.querySelector('.usage-quota-bars');
  const g = el => getComputedStyle(el);
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const draw = canvas.getContext('2d', { willReadFrequently: true });
  function luminance() {
    const linear = [...draw.getImageData(0, 0, 1, 1).data].slice(0, 3).map(channel => {
      const value = channel / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
  }
  function contrast(el) {
    const surfaces = [];
    for (let node = el; node; node = node.parentElement) {
      surfaces.unshift(g(node).backgroundColor);
      if (node === modal) break;
    }
    draw.clearRect(0, 0, 1, 1);
    for (const surface of surfaces) {
      draw.fillStyle = surface;
      draw.fillRect(0, 0, 1, 1);
    }
    const background = luminance();
    draw.fillStyle = g(el).color;
    draw.fillRect(0, 0, 1, 1);
    const foreground = luminance();
    return (Math.max(background, foreground) + 0.05) / (Math.min(background, foreground) + 0.05);
  }
  const textContrast = [...modal.querySelectorAll('*')].filter(el => el instanceof HTMLElement
    && el.getClientRects().length && g(el).visibility === 'visible'
    && [...el.childNodes].some(node => node.nodeType === Node.TEXT_NODE && node.textContent.trim()))
    .map(el => ({ text: el.textContent.trim().slice(0, 55), ratio: contrast(el) }));
  const segment = chart?.querySelector('.usage-quota-day span');
  const probe = document.createElement('div');
  probe.style.cssText = 'position:absolute;border-radius:var(--ui-radius-modal)';
  modal.append(probe);
  const modalRadiusToken = g(probe).borderRadius;
  probe.remove();
  return {
    viewport: { width: innerWidth, height: innerHeight }, rect: { x, y, width, height },
    shellBorder: border(modal), radius: g(modal).borderRadius, modalRadiusToken,
    paper: g(modal).backgroundColor,
    rail: modal.querySelector('.usage-quota-nav').getBoundingClientRect().width,
    bodyOverflow: body.scrollHeight - body.clientHeight,
    plotHeight: chart?.getBoundingClientRect().height ?? 0,
    rows: modal.querySelectorAll('.quota-channel-card').length,
    gridColumns: grid ? g(grid).gridTemplateColumns : '',
    bars: modal.querySelectorAll('.usage-quota-day').length,
    xTicks: modal.querySelectorAll('.usage-quota-x-axis span').length,
    gridLines: modal.querySelectorAll('.usage-quota-grid-lines i').length,
    segmentRadius: segment && g(segment).borderRadius,
    stackGap: segment?.parentElement ? g(segment.parentElement).gap : '',
    titleOutline: g(modal.querySelector('[data-overlay-autofocus]')).outlineStyle,
    minContrast: Math.min(...textContrast.map(item => item.ratio)),
    lowContrast: textContrast.filter(item => item.ratio < 4.5),
    debugOccurrences: [...modal.innerText.matchAll(/L1 账本|L2|损坏行|不含 .* 条未定价/g)].length,
    percentageCapsules: [...modal.querySelectorAll('.usage-quota-nav-value')].map(el => el.innerText),
  };
}

test('Electron checks both Frost themes, quota interactions, footer geometry and request lifetime', { timeout: 120_000 }, async t => {
  // The test window is kept hidden even if an enclosing UI run exports CI.
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.CI = 'false';
  const { page, open } = await openCraftFixture(
    t, "import './renderer/src/main.tsx';", installUsageFixture, { width: 1280, height: 800, focusable: false },
  );
  await page.setViewportSize({ width: 1280, height: 800 });
  const output = process.env.PEER_CRAFT_SCREENSHOTS;
  const cdp = output ? await page.context().newCDPSession(page) : undefined;
  if (output && cdp) {
    await mkdir(output, { recursive: true });
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 2, mobile: false });
  }
  const capture = async name => {
    if (!output || !cdp) return;
    const { data } = await cdp.send('Page.captureScreenshot', {
      format: 'png', fromSurface: true, captureBeyondViewport: true,
      clip: { x: 0, y: 0, width: 1280, height: 800, scale: 1 },
    });
    const png = Buffer.from(data, 'base64');
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [2560, 1600]);
    await writeFile(path.join(output, name), png);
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
    await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  }
  async function saveModal(name, expectedRows, columns = 2, bars = 30) {
    const dimensions = await page.evaluate(modalMetrics);
    metrics[name] = dimensions;
    assert.equal(dimensions.rect.width, 824);
    assert.ok(dimensions.rect.height >= 516 && dimensions.rect.height <= 760, JSON.stringify(dimensions));
    // Grid centering lands on a device pixel. A fractional modal height can sit
    // a fraction of a CSS pixel off the mathematical center.
    const centerDelta = (start, size, space) => Math.abs(start + size / 2 - space / 2);
    assert.ok(centerDelta(dimensions.rect.x, dimensions.rect.width, dimensions.viewport.width) < 0.5, JSON.stringify(dimensions.rect));
    assert.ok(centerDelta(dimensions.rect.y, dimensions.rect.height, dimensions.viewport.height) < 0.5, JSON.stringify(dimensions.rect));
    assert.deepEqual(dimensions.shellBorder, [1, 1, 1, 1]);
    assert.equal(dimensions.rail, 218);
    assert.equal(dimensions.radius, dimensions.modalRadiusToken);
    assert.equal(dimensions.rows, expectedRows);
    assert.equal(dimensions.bodyOverflow, 0);
    assert.deepEqual(dimensions.lowContrast, []);
    assert.equal(dimensions.debugOccurrences, 0);
    assert.equal(dimensions.bars, bars);
    if (bars > 0) {
      assert.equal(dimensions.xTicks, 3);
      assert.equal(dimensions.gridLines, 3);
    }
    assert.equal(dimensions.gridColumns.split(' ').length, columns);
    assert.equal(dimensions.titleOutline, 'none');
    if (dimensions.segmentRadius) {
      assert.equal(dimensions.segmentRadius, '2.5px');
      assert.equal(dimensions.stackGap, '1.5px');
    }
    await capture(name);
  }

  for (const theme of ['light', 'dark']) {
    await ready('overview', theme);
    const closed = await page.evaluate(footerMetrics);
    assert.equal(closed.shell.width, 240);
    assert.equal(closed.usage.width, 26);
    assert.equal(await page.locator('.bot-usage-alert').count(), 0);
    assert.equal(await page.evaluate(() => window.usageFixture.calls.length), 0);
    await show();
    const rail = modal.locator('.usage-quota-total');
    assert.match(await rail.innerText(), /\$.*\n\+ ¥.*订阅参考 ≈ \$/);
    await modal.locator('.quota-channel-card').filter({ hasText: 'DeepSeek' }).locator('.quota-channel-metric strong').getByText('¥186.20', { exact: true }).waitFor();
    await modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }).getByText('82%', { exact: true }).waitFor();
    await modal.locator('.usage-quota-nav-row').filter({ hasText: 'Claude Code' }).getByText('78%', { exact: true }).waitFor();
    await click(modal.getByRole('button', { name: 'Tokens', exact: true }));
    await modal.getByText('缓存命中 76%').waitFor();
    await saveModal(`quota-modal-overview-${theme}.png`, 4);
    if (theme === 'light') {
      await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'OpenRouter' }));
      await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
      await modal.getByRole('button', { name: '返回总览' }).waitFor();
      await modal.getByText('该渠道暂无独立费用流水').waitFor();
      await modal.getByText('余 $35.18 / $50.00').waitFor();
      await saveModal('quota-modal-peer-light.png', 1, 1, 0);
    } else {
      await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }));
      await click(modal.getByRole('button', { name: '费用', exact: true }));
      await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
      await modal.getByRole('button', { name: '返回总览' }).waitFor();
      await modal.locator('.quota-channel-card').filter({ hasText: 'Codex' }).locator('.quota-channel-metric strong').getByText('82%', { exact: true }).waitFor();
      await modal.locator('.usage-quota-cost-stack span').first().waitFor();
      await saveModal('quota-modal-codex-dark.png', 1, 1);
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
  await tooltip.getByText('订阅折算参考', { exact: true }).waitFor();
  assert.match(await tooltip.innerText(), /¥/);
  assert.match(await modal.locator('.usage-quota-readout').innerText(), /Codex.*Claude Code/);
  await modal.locator('.usage-quota-day').nth(20).dispatchEvent('pointerout', { pointerType: 'mouse', bubbles: true });
  const methodology = modal.locator('.usage-quota-methodology');
  await methodology.focus();
  const explanation = page.getByRole('tooltip').filter({ hasText: '定价目录 2026-12-05' });
  await explanation.waitFor();
  assert.match(await explanation.innerText(), /暂?无价格.*部分覆盖.*设置 → 使用统计/);
  const day = modal.locator('.usage-quota-day').nth(20);
  await day.focus();
  // Electron's macOS native key dispatch waits for an active window. The
  // hidden fixture dispatches keyboard events through the real renderer.
  await day.dispatchEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.equal(await page.evaluate(() => document.activeElement === document.querySelectorAll('.usage-quota-day')[21]), true);
  const focus = await modal.locator('.usage-quota-day').nth(21).evaluate(el => {
    const { outlineColor, outlineStyle } = getComputedStyle(el);
    const canvas = document.createElement('canvas').getContext('2d');
    canvas.fillStyle = outlineColor;
    canvas.fillRect(0, 0, 1, 1);
    const rgb = [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3);
    return { outlineStyle, chroma: Math.max(...rgb) - Math.min(...rgb) };
  });
  assert.deepEqual(focus, { outlineStyle: 'solid', chroma: 0 });
  metrics.keyboardChartFocus = focus;
  await modal.getByRole('combobox', { name: '图表币种' }).selectOption('CNY');
  assert.equal(await modal.locator('[data-cost-basis="subscriptionEquivalentByCurrency"]').count(), 0);
  const close = modal.getByRole('button', { name: '关闭', exact: true });
  await close.focus();
  // The methodology tooltip owns Escape until its blur dismissal completes.
  await explanation.waitFor({ state: 'detached' });
  await close.dispatchEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  await modal.waitFor({ state: 'detached' });
  assert.ok(await trigger.evaluate(button => document.activeElement === button));
  metrics.escapeFocusRestored = true;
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
  await modal.locator('.usage-quota-day').first().waitFor();
  assert.equal((await page.evaluate(readIdle)).requests, idleEnd.requests);
  await click(modal.getByRole('button', { name: '关闭' }));
  await modal.waitFor({ state: 'detached' });
  await page.evaluate(() => window.usageFixture.expireCache());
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
  await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  assert.equal(await modal.locator('.quota-channel-card').filter({ hasText: 'Codex' }).count(), 0);
  assert.equal(await modal.locator('.quota-channel-card').filter({ hasText: 'Claude Code' }).count(), 1);
  metrics.changedAccount = { staleCodexWindows: 0, currentClaudeWindows: 1 };
  await page.evaluate(() => { window.usageFixture.failNextGlobal = true; });
  const refresh = modal.getByRole('button', { name: '刷新配额' });
  await refresh.focus();
  await click(refresh);
  await modal.getByText('上次读取的数据，请刷新').waitFor();
  await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  assert.ok(await refresh.evaluate(button => document.activeElement === button));
  await click(refresh);
  await modal.getByText('上次读取的数据，请刷新').waitFor({ state: 'hidden' });
  await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  assert.ok(await refresh.evaluate(button => document.activeElement === button));
  metrics.readFailure = { previousDataMarkedStale: true, refreshRecovered: true, focusRetained: true };
  await click(close);
  await modal.waitFor({ state: 'detached' });

  await ready('unopted', 'dark');
  await show();
  await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }));
  await modal.getByText('尚未开启 Codex 本机日志读取').waitFor();
  await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  assert.equal(await modal.locator('.usage-quota-ring').count(), 0);
  assert.equal(await modal.locator('.quota-channel-card').filter({ hasText: 'Codex' }).count(), 0);
  await click(modal.getByRole('button', { name: '开启本机统计' }));
  await modal.getByText('尚未开启 Codex 本机日志读取').waitFor({ state: 'hidden' });
  assert.equal(await page.evaluate(() => localStorage.getItem('peer.usage.local-logs')), '["codex"]');
  await modal.locator('.usage-quota-period select').selectOption('7d');
  await page.waitForFunction(() => document.querySelectorAll('.usage-quota-day').length === 7);
  await modal.locator('.usage-quota-period select').selectOption('daily');
  await page.waitForFunction(() => document.querySelectorAll('.usage-quota-day').length === 1);
  await click(modal.locator('.usage-quota-refresh[aria-disabled="false"]'));
  await page.waitForFunction(() => window.usageFixture.calls.some(query => query.includeDaily && query.forceRefresh));
  await click(modal.getByRole('button', { name: '完整统计与预算' }));
  await modal.waitFor({ state: 'detached' });
  await click(page.getByRole('button', { name: '数据源', exact: true }));
  await page.getByRole('switch', { name: 'Codex 本机日志' }).waitFor();
  assert.equal(await page.getByRole('switch', { name: 'Codex 本机日志' }).getAttribute('aria-checked'), 'true');
  await click(page.getByRole('switch', { name: 'Codex 本机日志' }));
  assert.equal(await page.evaluate(() => localStorage.getItem('peer.usage.local-logs')), '[]');

  await ready('no-budget', 'light');
  await show();
  await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  assert.equal(await modal.locator('.usage-quota-errors').count(), 0);
  assert.equal(await modal.locator('.quota-channel-card').count(), 0);
  await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'Peer Core' }));
  await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  const setup = modal.getByRole('button', { name: '设置月度预算' });
  await setup.waitFor();
  await modal.getByText('Prompt 缓存命中率').waitFor();
  await modal.getByText('76%', { exact: true }).waitFor();
  assert.equal(await modal.locator('.usage-quota-nav-row').filter({ hasText: 'Peer Core' }).locator('.usage-quota-nav-value').count(), 0);
  await click(setup);
  await modal.waitFor({ state: 'detached' });
  await click(page.getByRole('button', { name: '数据源', exact: true }));
  await page.getByRole('switch', { name: 'Codex 本机日志' }).waitFor();
  metrics.budgetFallback = { percentFromCache: 76, budgetPillAbsent: true, settingsOpened: true };

  for (const [theme, name] of [['dark', 'obsidian'], ['light', 'paper']]) {
    await ready('quota-nine', theme);
    await show();
    assert.equal(await modal.locator('.quota-channel-card').count(), 5);
    const go = modal.locator('.quota-channel-card').filter({ hasText: 'OpenCode Go' });
    assert.equal(await go.count(), 1);
    await go.getByText('5h 窗口', { exact: true }).waitFor();
    await go.getByText('每周窗口', { exact: true }).waitFor();
    await go.getByText('每月窗口', { exact: true }).waitFor();
    assert.equal(await modal.locator('.usage-quota-scroll-hint').count(), 0);
    assert.equal(await modal.locator('.usage-quota-errors').count(), 0);
    metrics[`${name}9cards`] = await page.evaluate(modalMetrics);
    const scroll = await modal.locator('.usage-quota-grid').evaluate(el => ({
      viewport: el.clientHeight, height: el.scrollHeight, overflow: getComputedStyle(el).overflowY,
    }));
    assert.ok(scroll.height - scroll.viewport <= 1, JSON.stringify(scroll));
    assert.equal(scroll.overflow, 'visible');
    metrics[`${name}Scroll`] = scroll;
    await capture(`${name}-quota-with-opencode-9cards.png`);
    // Seven channels plus one global snapshot. Switching the selected
    // channel is a projection of the current read, never a new load.
    const groups = await page.evaluate(() => window.usageFixture.calls.map(call => call.filters?.groupId ?? 'global'));
    assert.equal(groups.length, 8);
    assert.equal(new Set(groups).size, 8);
    const directoryReads = await page.evaluate(() => window.usageFixture.workspaceReads);
    assert.ok(directoryReads > 0 && directoryReads < 10);
    await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'OpenCode Go' }));
    await modal.locator('.quota-channel-card').filter({ hasText: 'OpenCode Go' }).waitFor();
    await click(modal.locator('.usage-quota-nav-row').filter({ hasText: 'Codex' }));
    await modal.locator('.quota-channel-card').filter({ hasText: 'Codex' }).waitFor();
    await click(close);
    await modal.waitFor({ state: 'detached' });
    await page.waitForTimeout(250);
    assert.equal((await page.evaluate(readIdle)).requests, groups.length);
    assert.equal(await page.evaluate(() => window.usageFixture.workspaceReads), directoryReads);
  }

  await ready('quota-loading', 'dark');
  await click(trigger);
  await modal.getByText('正在读取近 30 天用量…').waitFor();
  assert.equal(await modal.getByText('暂无输入用量').count(), 0);
  assert.equal(await modal.getByText('此周期暂无活动').count(), 0);
  assert.equal(await modal.locator('.quota-channel-card').count(), 0);
  await modal.getByText('正在读取配额…').waitFor();
  await capture('obsidian-quota-loading-honest.png');
  await page.evaluate(() => (window.usageFixture.releaseLoading ?? []).forEach(resolve => resolve()));

  await ready('quota-timeout', 'dark');
  await click(trigger);
  await modal.locator('.quota-channel-card').filter({ hasText: 'OpenCode Go' }).getByText('每月窗口', { exact: true }).waitFor();
  assert.equal(await modal.locator('.usage-quota-refresh').getAttribute('aria-disabled'), 'true');
  await click(modal.getByText('1 个渠道暂不可用（查看详情）'));
  const failures = modal.locator('.usage-quota-errors');
  await failures.getByText('Grok', { exact: true }).waitFor();
  await failures.getByText('服务商响应超时', { exact: false }).waitFor();
  await capture('obsidian-quota-channel-error-detail.png');
  await page.evaluate(() => { window.usageFixture.timeoutGrok = false; });
  await click(failures.getByRole('button', { name: '重试' }));
  await failures.waitFor({ state: 'detached' });
  assert.deepEqual(await page.evaluate(() => window.usageFixture.calls.filter(call => call.forceRefresh)
    .map(call => call.filters?.groupId)), ['grok']);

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
    }
  }
  metrics.pageErrors = errors;
  if (process.env.PEER_CRAFT_SCREENSHOTS) {
    await writeFile(path.join(process.env.PEER_CRAFT_SCREENSHOTS, 'measurements.json'), JSON.stringify(metrics, null, 2));
  }
  assert.deepEqual(errors, []);
});
