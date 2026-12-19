import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installOfflineQuotaFixture() {
  const params = new URLSearchParams(location.search);
  const locale = params.get('lang') || 'zh-CN';
  const theme = params.get('theme') || 'light';
  const observedAt = new Date().toISOString();
  const reset = minutes => String(Math.floor(Date.now() / 1000 + minutes * 60));

  localStorage.setItem('peer.projectAgent.botListWidth', '240');
  localStorage.setItem('peer.usage.local-logs', JSON.stringify(['codex', 'claude_code']));

  const settings = {
    locale,
    appearance: { mode: theme, windowMaterial: 'solid' },
    projectAgent: { shell: 'bots' },
  };

  const provider = (name, id, authMethod = 'api_key') => ({
    id,
    groupId: id,
    provider: id,
    channelId: id,
    name,
    model: id,
    enabled: true,
    apiKeyConfigured: true,
    accountUsageRevision: `item378-${id}`,
    authMethod,
  });

  const providers = [
    provider('OpenCode Go', 'opencode-go', 'api_key'),
    provider('Codex', 'codex', 'oauth_chatgpt'),
    provider('GLM Coding Plan', 'glm-coding-plan-cn', 'api_key'),
    provider('Grok', 'grok', 'oauth_grok'),
    provider('DeepSeek', 'deepseek', 'api_key'),
  ];

  const runtimeQuotaChannels = [
    {
      channelId: 'antigravity',
      sourceKind: 'runtime',
      freshness: 'unavailable',
      refreshFailure: 'network_error',
      windows: [],
    },
    {
      channelId: 'cursor',
      sourceKind: 'runtime',
      freshness: 'unavailable',
      refreshFailure: 'not_logged_in',
      windows: [],
    },
  ];

  const l1 = {
    source: 'peer',
    status: 'observed',
    freshness: 'current',
    observedAt,
    coverage: { files: 1, scannedBytes: 4200, damagedLines: 0, gaps: 0, partial: false },
    page: { rows: [], totals: {}, nextOffset: null },
  };
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };

  const weights = [
    35, 22, 18, 48, 30, 24, 55, 40, 62, 25,
    44, 78, 66, 115, 52, 85, 74, 142, 96, 118,
    132, 70, 58, 42, 68, 92, 115, 188, 240, 135,
  ];
  const daily = weights.map((weight, index) => {
    const usd = Math.round(weight * 4.2) / 100;
    const cny = Math.round(weight * 9.1) / 100;
    const subUsd = Math.round(weight * 155) / 100;
    const peerTokens = weight * 260_000;
    const codexTokens = weight * 410_000;
    const peerSessions = Math.max(1, Math.round(weight / 28));
    const codexSessions = Math.max(1, Math.round(weight / 35));
    return {
      date: new Date(Date.UTC(2026, 10, 10 + index)).toISOString().slice(0, 10),
      totalTokens: peerTokens + codexTokens,
      estimatedCostUsd: usd,
      apiActualByCurrency: { USD: usd, CNY: cny },
      subscriptionEquivalentByCurrency: { USD: subUsd },
      costByCurrency: { USD: usd + subUsd, CNY: cny },
      sessions: peerSessions + codexSessions,
      observations: (peerSessions + codexSessions) * 2,
      missingPrices: 0,
      bySource: {
        peer: {
          inputTokens: peerTokens * 0.2,
          totalTokens: peerTokens,
          outputTokens: peerTokens * 0.15,
          cacheReadTokens: peerTokens * 0.65,
          cacheWriteTokens: 0,
          sessions: peerSessions,
          observations: peerSessions * 2,
          estimatedCostUsd: usd,
          apiActualByCurrency: { USD: usd, CNY: cny },
          missingPrices: 0,
        },
        codex: {
          inputTokens: codexTokens * 0.2,
          totalTokens: codexTokens,
          outputTokens: codexTokens * 0.15,
          cacheReadTokens: codexTokens * 0.65,
          cacheWriteTokens: 0,
          sessions: codexSessions,
          observations: codexSessions * 2,
          estimatedCostUsd: null,
          subscriptionEquivalentByCurrency: { USD: subUsd },
          missingPrices: 0,
        },
      },
    };
  });

  const activityTotals = {
    inputTokens: 12_400_000,
    outputTokens: 3_100_000,
    cacheReadTokens: 48_500_000,
    cacheWriteTokens: 1_200_000,
    totalTokens: 65_200_000,
    observations: 312,
    sessions: 64,
    turns: 312,
    providerRequestCount: 312,
    unknownRequestCounts: 0,
    missingPrices: 0,
    apiActualByCurrency: { USD: 95.04, CNY: 208.72 },
    subscriptionEquivalentByCurrency: { USD: 3587.33 },
  };
  const activity = {
    totals: activityTotals,
    trend: daily.slice(-7).map(day => ({
      period: day.date,
      ...activityTotals,
      totalTokens: day.totalTokens,
      apiActualByCurrency: day.apiActualByCurrency,
      subscriptionEquivalentByCurrency: day.subscriptionEquivalentByCurrency,
    })),
    interval: 'day',
    unverifiedLocal: {},
    byModel: [{ key: 'claude-sonnet-4.6', groupId: 'opencode-go', runtimeKind: 'peer', subscription: false, ...activityTotals }],
    byRuntime: [{ key: 'peer', groupId: null, runtimeKind: 'peer', subscription: false, ...activityTotals }],
    byBot: [{ key: 'fixture-dev', groupId: null, runtimeKind: null, subscription: false, ...activityTotals }],
    byRole: [{ key: 'project_agent', groupId: null, runtimeKind: null, subscription: false, ...activityTotals }],
    byChannel: [{ key: 'opencode-go', groupId: 'opencode-go', runtimeKind: null, subscription: false, ...activityTotals }],
  };

  const quotas = groupId => {
    const win = (name, remainingPercent, minutes, runtimeKind) => ({
      window: { window: name, remainingPercent, resetsAt: reset(minutes), runtimeKind },
    });
    if (groupId === 'codex') return [win('5h', 84, 194, 'codex'), win('weekly', 84, 7380, 'codex')];
    if (groupId === 'opencode-go') return [
      { id: '5h', remainingPercent: 84, reset: reset(194) },
      { id: 'weekly', remainingPercent: 35, reset: reset(3000) },
      { id: 'monthly', remainingPercent: 66, reset: reset(7380) },
    ];
    if (groupId === 'glm-coding-plan-cn') return [win('计划请求', 84, 194), win('计划 Token', 92, 5400)];
    if (groupId === 'grok') return [win('monthly', 88, 3840)];
    return [];
  };

  const bots = [
    ['fixture-peer', 'Peer', 'circle', 'grey', 'global', '已就绪'],
    ['fixture-dev', 'peer-dev', 'star', 'teal', 'project', 'Item #378 视觉回归验收'],
  ].map(([workspaceId, displayName, shape, color, kind, preview]) => ({
    workspaceId,
    profile: { workspaceId, displayName, kind, avatar: { kind: 'generated', shape, color, variant: 0, neck: 'none' } },
    state: { running: 0, needsYou: 0, unread: 0 },
    activeSessions: [],
    preview,
    lastActiveAt: observedAt,
  }));

  const tracker = { snapshotCalls: [], refreshCalls: 0 };
  window.item378Fixture = tracker;

  window.peerAgent = new Proxy({
    initialSettings: settings,
    getBootstrap: async () => ({
      availableLocales: ['zh-CN', 'en-US'],
      capabilities: [],
      projects: [],
      llmProviders: providers.map(item => ({ ...item })),
      session: { sessionId: 'fixture-378', status: 'local_ready', accessLevel: 'full_access', locale },
    }),
    getSettings: async () => settings,
    getShortcutStatus: async () => null,
    modelRoutingGet: async () => ({ routing: { tiers: {}, roles: {}, verifierPreferDifferentFamily: false }, providers: [], singleModel: false }),
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({ ok: true, items: bots }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: true, pinned: true, revision: 'fixture' }),
    projectAgentEnsureGlobal: async () => ({ ok: true }),
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, teams: [] }),
    updaterGetStatus: async () => ({
      currentVersion: '0.1.0-rc.55', availableVersion: '0.1.0-rc.55', channel: 'beta', preference: 'auto', enabled: true, phase: 'idle',
    }),
    llmListProviders: async () => providers.map(item => ({ ...item })),
    usageGetChannelBudget: async () => ({ revision: 'unset' }),
    usageGetSnapshot: async query => {
      tracker.snapshotCalls.push(query);
      if (query.forceRefresh || (!query.filters?.groupId && query.includeActivity)) {
        tracker.refreshCalls += 1;
      }
      const group = query.filters?.groupId;
      const { localLogs = [] } = query;
      const windows = quotas(group);
      const l4 = group === 'deepseek'
        ? { status: 'unavailable', vendor: { status: 'observed', balances: [{ currency: 'CNY', total: '186.20' }] } }
        : group
          ? { ...unavailable, vendor: { ...unavailable, missingReason: 'endpoint_not_supported' } }
          : unavailable;
      return {
        schemaVersion: 1,
        catalogVersion: '2026-12-05',
        observedAt,
        account: group ? { accountScope: group, accountUsageRevision: `item378-${group}` } : null,
        l1,
        l2: localLogs.map(source => ({ source, observation: { ...l1, source } })),
        l3: windows.length
          ? { status: 'observed', source: group === 'opencode-go' ? 'official_api' : 'official_subscription', observedAt, windows }
          : unavailable,
        l4,
        interruptions: [],
        ...(!group ? { quotaChannels: runtimeQuotaChannels } : {}),
        ...(query.includeDaily ? { daily } : {}),
        ...(query.includeActivity ? { activity } : {}),
      };
    },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['botBus', 'resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      if (typeof key === 'string' && key.startsWith('on')) return () => () => {};
      return async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
    },
  });
}

function measureOfflinePanelInModal() {
  const modal = document.querySelector('.usage-quota-modal');
  const content = modal.querySelector('.usage-quota-content');
  const footer = modal.querySelector('.usage-quota-total');
  const panel = modal.querySelector('.quota-offline-panel');
  const name = panel.querySelector('.quota-offline-name');
  const status = panel.querySelector('.quota-offline-status');
  const dot = panel.querySelector('.quota-offline-dot');
  const hint = panel.querySelector('.quota-offline-hint');
  const retry = panel.querySelector('.quota-offline-retry');
  const empty = modal.querySelector('.usage-quota-ledger-empty');

  const panelStyle = getComputedStyle(panel);
  const nameStyle = getComputedStyle(name);
  const hintStyle = getComputedStyle(hint);
  const retryStyle = getComputedStyle(retry);
  const emptyStyle = getComputedStyle(empty);
  const modalRect = modal.getBoundingClientRect();
  const footerRect = footer.getBoundingClientRect();
  const retryRect = retry.getBoundingClientRect();
  const panelRect = panel.getBoundingClientRect();
  const emptyRect = empty.getBoundingClientRect();

  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  const rgba = value => {
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = value;
    ctx.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
    return { r, g, b, a };
  };

  return {
    panel: {
      backgroundColor: panelStyle.backgroundColor,
      backgroundAlpha: rgba(panelStyle.backgroundColor).a,
      paddingTop: parseFloat(panelStyle.paddingTop),
      paddingRight: parseFloat(panelStyle.paddingRight),
      paddingBottom: parseFloat(panelStyle.paddingBottom),
      paddingLeft: parseFloat(panelStyle.paddingLeft),
      borderTopWidth: parseFloat(panelStyle.borderTopWidth),
      borderRightWidth: parseFloat(panelStyle.borderRightWidth),
      borderBottomWidth: parseFloat(panelStyle.borderBottomWidth),
      borderLeftWidth: parseFloat(panelStyle.borderLeftWidth),
      width: Math.round(panelRect.width * 100) / 100,
      height: Math.round(panelRect.height * 100) / 100,
    },
    name: {
      text: name.textContent.trim(),
      fontSize: parseFloat(nameStyle.fontSize),
      fontWeight: nameStyle.fontWeight,
    },
    status: {
      text: status.textContent.trim(),
      tone: status.getAttribute('data-tone'),
      dotWidth: dot.getBoundingClientRect().width,
      dotHeight: dot.getBoundingClientRect().height,
    },
    hint: {
      text: hint.textContent.trim(),
      fontSize: parseFloat(hintStyle.fontSize),
    },
    retry: {
      text: retry.textContent.trim(),
      height: Math.round(retryRect.height * 100) / 100,
      paddingLeft: parseFloat(retryStyle.paddingLeft),
      paddingRight: parseFloat(retryStyle.paddingRight),
      fontSize: parseFloat(retryStyle.fontSize),
      borderTopWidth: parseFloat(retryStyle.borderTopWidth),
      backgroundColor: retryStyle.backgroundColor,
      hasSvgIcon: Boolean(retry.querySelector('svg.peer-icon')),
    },
    ledgerEmpty: {
      backgroundColor: emptyStyle.backgroundColor,
      backgroundAlpha: rgba(emptyStyle.backgroundColor).a,
      borderTopWidth: parseFloat(emptyStyle.borderTopWidth),
      height: Math.round(emptyRect.height * 100) / 100,
      hasSvgIcon: Boolean(empty.querySelector('svg.peer-icon')),
      title: empty.querySelector('strong')?.textContent.trim() ?? '',
      hint: empty.querySelector('p')?.textContent.trim() ?? '',
    },
    overflow: {
      modalHorizontal: modal.scrollWidth > modal.clientWidth,
      contentHorizontal: content.scrollWidth > content.clientWidth,
      footerClipped: footerRect.bottom > modalRect.bottom - 1 || footer.scrollHeight > footer.clientHeight,
    },
  };
}

function measureOfflineInSettings() {
  const root = document.querySelector('.usage-settings');
  const panel = root.querySelector('.quota-offline-panel');
  const name = panel.querySelector('.quota-offline-name');
  const hint = panel.querySelector('.quota-offline-hint');
  const retry = panel.querySelector('.quota-offline-retry');
  const row = root.querySelector('.quota-offline-list .quota-offline-row');

  const panelStyle = getComputedStyle(panel);
  const nameStyle = getComputedStyle(name);
  const hintStyle = getComputedStyle(hint);
  const retryStyle = getComputedStyle(retry);
  const rowStyle = getComputedStyle(row);

  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  const alphaOf = value => {
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = value;
    ctx.fillRect(0, 0, 1, 1);
    return ctx.getImageData(0, 0, 1, 1).data[3];
  };

  return {
    panel: {
      backgroundColor: panelStyle.backgroundColor,
      backgroundAlpha: alphaOf(panelStyle.backgroundColor),
      paddingTop: parseFloat(panelStyle.paddingTop),
      paddingLeft: parseFloat(panelStyle.paddingLeft),
      borderTopWidth: parseFloat(panelStyle.borderTopWidth),
    },
    name: {
      text: name.textContent.trim(),
      fontSize: parseFloat(nameStyle.fontSize),
    },
    hint: {
      text: hint.textContent.trim(),
      fontSize: parseFloat(hintStyle.fontSize),
    },
    retry: {
      text: retry.textContent.trim(),
      height: Math.round(retry.getBoundingClientRect().height * 100) / 100,
      paddingLeft: parseFloat(retryStyle.paddingLeft),
      fontSize: parseFloat(retryStyle.fontSize),
      borderTopWidth: parseFloat(retryStyle.borderTopWidth),
      hasSvgIcon: Boolean(retry.querySelector('svg.peer-icon')),
    },
    row: {
      text: row.textContent.trim(),
      height: Math.round(row.getBoundingClientRect().height * 100) / 100,
      paddingLeft: parseFloat(rowStyle.paddingLeft),
      fontSize: parseFloat(rowStyle.fontSize),
      borderTopWidth: parseFloat(rowStyle.borderTopWidth),
    },
    horizontalOverflow: root.scrollWidth > root.clientWidth,
  };
}

async function tabToAndMeasureFocus(page, selector) {
  await page.evaluate(sel => {
    const target = document.querySelector(sel);
    if (!target) throw new Error(`Missing focus target ${sel}`);
    const focusables = [...document.querySelectorAll('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])')]
      .filter(el => !el.disabled && el.offsetParent !== null);
    const index = focusables.indexOf(target);
    if (index > 0) {
      focusables[index - 1].focus();
    } else {
      target.focus();
    }
  }, selector);
  await page.keyboard.press('Tab');
  return page.evaluate(sel => {
    const target = document.querySelector(sel);
    const active = document.activeElement === target;
    const focusVisible = target.matches(':focus-visible');
    const style = getComputedStyle(target);
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = style.outlineColor;
    ctx.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
    const spread = Math.max(r, g, b) - Math.min(r, g, b);
    return {
      active,
      focusVisible,
      outlineStyle: style.outlineStyle,
      outlineWidth: parseFloat(style.outlineWidth),
      outlineOffset: parseFloat(style.outlineOffset),
      outlineColor: style.outlineColor,
      outlineRgb: { r, g, b, a, spread },
      neutralZeroBlue: a > 0 && spread <= 8,
      boxShadow: style.boxShadow,
    };
  }, selector);
}

test('QuotaOfflinePanel, offline rows, and empty channel ledger render with Frost v2 polish in hidden Electron', { timeout: 120_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.CI = 'false';

  const width = 1220;
  const height = 780;
  const { app, page, open } = await openCraftFixture(
    t,
    "import './renderer/src/main.tsx';",
    installOfflineQuotaFixture,
    { width, height },
  );
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: 'reduce' });

  const outDir = process.env.PEER_ITEM_378_OUT_DIR;
  const cdp = outDir ? await page.context().newCDPSession(page) : undefined;
  if (outDir && cdp) {
    await mkdir(outDir, { recursive: true });
    await cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 2, mobile: false });
  }

  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  page.on('console', message => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });

  const capture = async filename => {
    if (!outDir || !cdp) return null;
    const { data } = await cdp.send('Page.captureScreenshot', {
      format: 'png',
      fromSurface: true,
      captureBeyondViewport: true,
      clip: { x: 0, y: 0, width, height, scale: 1 },
    });
    const filePath = path.join(outDir, filename);
    await writeFile(filePath, Buffer.from(data, 'base64'));
    return filePath;
  };

  const checkWindowHidden = async label => {
    const state = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    assert.equal(state.windowVisible, false, `${label}: windowVisible must be false`);
    assert.equal(state.windowFocused, false, `${label}: windowFocused must be false`);
    return state;
  };

  const modalThemes = {};
  for (const [theme, slug] of [['light', 'paper'], ['dark', 'obsidian']]) {
    await open('offline', theme, 'zh-CN');
    const trigger = page.locator('.bot-usage-button');
    await trigger.waitFor();
    await page.locator(`html[data-theme="${theme}"]`).waitFor();
    await trigger.evaluate(button => button.click());

    const modal = page.locator('.usage-quota-modal');
    await modal.waitFor();
    await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
    const antigravityNav = modal.locator('.usage-quota-nav-row[data-channel-id="antigravity"]');
    await antigravityNav.waitFor();
    await antigravityNav.evaluate(button => button.click());

    await modal.locator('.quota-offline-panel[data-channel-id="antigravity"]').waitFor();
    await modal.locator('.usage-quota-ledger-empty').waitFor();
    await page.evaluate(() => document.fonts.ready);

    const windowState = await checkWindowHidden(`modal-${slug}`);
    const screenshotPath = await capture(`item-378-quota-offline-${slug}.png`);
    const metrics = await page.evaluate(measureOfflinePanelInModal);
    const retryFocus = await tabToAndMeasureFocus(page, '.usage-quota-modal .quota-offline-retry');

    const beforeRetryCalls = await page.evaluate(() => window.item378Fixture.refreshCalls);
    await modal.locator('.quota-offline-retry').evaluate(button => button.click());
    await page.waitForFunction(prev => window.item378Fixture.refreshCalls > prev, beforeRetryCalls);
    const afterRetryCalls = await page.evaluate(() => window.item378Fixture.refreshCalls);

    // Also verify active channel without independent ledger (OpenCode Go) renders ledger empty without clipping.
    const openCodeNav = modal.locator('.usage-quota-nav-row[data-channel-id="opencode-go"]');
    await openCodeNav.evaluate(button => button.click());
    await modal.locator('.usage-quota-ledger-empty').waitFor();
    const activeNoLedger = await page.evaluate(() => {
      const modalEl = document.querySelector('.usage-quota-modal');
      const contentEl = modalEl.querySelector('.usage-quota-content');
      const footerEl = modalEl.querySelector('.usage-quota-total');
      const emptyEl = modalEl.querySelector('.usage-quota-ledger-empty');
      return {
        emptyHeight: Math.round(emptyEl.getBoundingClientRect().height * 100) / 100,
        contentHorizontalOverflow: contentEl.scrollWidth > contentEl.clientWidth,
        footerClipped: footerEl.getBoundingClientRect().bottom > modalEl.getBoundingClientRect().bottom - 1,
      };
    });

    assert.ok(metrics.panel.backgroundAlpha > 0, `${slug}: offline panel background must not be transparent`);
    assert.ok(metrics.panel.paddingLeft >= 14, `${slug}: panel paddingLeft (${metrics.panel.paddingLeft}) >= 14`);
    assert.ok(metrics.panel.paddingTop >= 12, `${slug}: panel paddingTop (${metrics.panel.paddingTop}) >= 12`);
    assert.equal(metrics.panel.borderTopWidth, 0, `${slug}: panel must be borderless`);
    assert.equal(metrics.name.fontSize, 13, `${slug}: offline name fontSize must be 13`);
    assert.equal(metrics.hint.fontSize, 12, `${slug}: offline hint fontSize must be 12`);
    assert.equal(metrics.status.tone, 'warn', `${slug}: network_error must use warn tone`);
    assert.equal(metrics.status.dotWidth, 6);
    assert.ok(metrics.retry.height >= 30, `${slug}: retry height (${metrics.retry.height}) >= 30`);
    assert.ok(metrics.retry.paddingLeft >= 10, `${slug}: retry paddingLeft (${metrics.retry.paddingLeft}) >= 10`);
    assert.ok(metrics.retry.fontSize <= 13, `${slug}: retry fontSize (${metrics.retry.fontSize}) <= 13`);
    assert.equal(metrics.retry.borderTopWidth, 0, `${slug}: retry button must be borderless`);
    assert.equal(metrics.retry.hasSvgIcon, true, `${slug}: retry button must render PeerIcon SVG`);
    assert.ok(metrics.ledgerEmpty.backgroundAlpha > 0, `${slug}: empty ledger must have Frost surface background`);
    assert.equal(metrics.ledgerEmpty.borderTopWidth, 0, `${slug}: empty ledger must be borderless`);
    assert.ok(metrics.ledgerEmpty.height >= 128, `${slug}: empty ledger height (${metrics.ledgerEmpty.height}) >= 128`);
    assert.equal(metrics.ledgerEmpty.hasSvgIcon, true, `${slug}: empty ledger must render PeerIcon SVG`);
    assert.equal(metrics.overflow.modalHorizontal, false, `${slug}: zero horizontal overflow on modal`);
    assert.equal(metrics.overflow.contentHorizontal, false, `${slug}: zero horizontal overflow on content`);
    assert.equal(metrics.overflow.footerClipped, false, `${slug}: zero footer clipping`);

    assert.equal(retryFocus.active, true, `${slug}: retry button must receive Tab focus`);
    assert.equal(retryFocus.focusVisible, true, `${slug}: retry button must match :focus-visible on Tab`);
    assert.notEqual(retryFocus.outlineStyle, 'none', `${slug}: retry :focus-visible outline must be visible`);
    assert.ok(retryFocus.outlineWidth >= 1, `${slug}: retry :focus-visible outlineWidth >= 1`);
    assert.equal(retryFocus.neutralZeroBlue, true, `${slug}: retry :focus-visible outline must be neutral zero-blue (${retryFocus.outlineColor})`);
    assert.equal(retryFocus.boxShadow, 'none', `${slug}: retry :focus-visible must have box-shadow: none`);
    assert.ok(afterRetryCalls > beforeRetryCalls, `${slug}: clicking retry must trigger refresh callback`);

    assert.ok(activeNoLedger.emptyHeight >= 128, `${slug}: active channel empty ledger height >= 128`);
    assert.equal(activeNoLedger.contentHorizontalOverflow, false);
    assert.equal(activeNoLedger.footerClipped, false);

    modalThemes[slug] = {
      ...windowState,
      ...metrics,
      retryFocus,
      retryRefreshDelta: afterRetryCalls - beforeRetryCalls,
      activeNoLedger,
      screenshotPath,
    };
  }

  // Settings -> 使用统计 (Paper light) showing both .quota-offline-panel and .quota-offline-row
  await open('offline', 'light', 'zh-CN');
  await page.locator('.bot-settings-button').waitFor();
  await page.locator('.bot-settings-button').evaluate(button => button.click());
  await page.locator('.settings-nav-item').getByText('使用统计', { exact: true }).evaluate(button => button.click());
  await page.locator('.usage-settings .quota-offline-list .quota-offline-row[data-channel-id="antigravity"]').waitFor();
  await page.locator('.usage-settings .quota-offline-list .quota-offline-row[data-channel-id="antigravity"]').evaluate(button => button.click());
  await page.locator('.usage-settings .quota-offline-panel[data-channel-id="antigravity"]').waitFor();
  await page.locator('.usage-settings .quota-offline-list .quota-offline-row[data-channel-id="cursor"]').waitFor();
  await page.evaluate(() => document.fonts.ready);

  const settingsWindowState = await checkWindowHidden('settings-paper');
  const settingsScreenshotPath = await capture('item-378-settings-offline-paper.png');
  const settingsMetrics = await page.evaluate(measureOfflineInSettings);
  const settingsRetryFocus = await tabToAndMeasureFocus(page, '.usage-settings .quota-offline-retry');
  const settingsRowFocus = await tabToAndMeasureFocus(page, '.usage-settings .quota-offline-row');

  const settingsBeforeCalls = await page.evaluate(() => window.item378Fixture.refreshCalls);
  await page.locator('.usage-settings .quota-offline-retry').evaluate(button => button.click());
  await page.waitForFunction(prev => window.item378Fixture.refreshCalls > prev, settingsBeforeCalls);
  const settingsAfterCalls = await page.evaluate(() => window.item378Fixture.refreshCalls);

  assert.ok(settingsMetrics.panel.backgroundAlpha > 0, 'settings: offline panel background must not be transparent');
  assert.ok(settingsMetrics.panel.paddingLeft >= 14, 'settings: panel paddingLeft >= 14');
  assert.ok(settingsMetrics.panel.paddingTop >= 12, 'settings: panel paddingTop >= 12');
  assert.equal(settingsMetrics.panel.borderTopWidth, 0, 'settings: panel must be borderless');
  assert.equal(settingsMetrics.name.fontSize, 13, 'settings: offline name fontSize == 13');
  assert.equal(settingsMetrics.hint.fontSize, 12, 'settings: offline hint fontSize == 12');
  assert.ok(settingsMetrics.retry.height >= 30, 'settings: retry height >= 30');
  assert.ok(settingsMetrics.retry.paddingLeft >= 10, 'settings: retry paddingLeft >= 10');
  assert.ok(settingsMetrics.retry.fontSize <= 13, 'settings: retry fontSize <= 13');
  assert.equal(settingsMetrics.retry.borderTopWidth, 0, 'settings: retry borderTopWidth == 0');
  assert.ok(settingsMetrics.row.height >= 34, 'settings: offline row height >= 34');
  assert.ok(settingsMetrics.row.paddingLeft >= 10, 'settings: offline row paddingLeft >= 10');
  assert.equal(settingsMetrics.row.fontSize, 12.5, 'settings: offline row fontSize == 12.5');
  assert.equal(settingsMetrics.row.borderTopWidth, 0, 'settings: offline row borderTopWidth == 0');
  assert.equal(settingsMetrics.horizontalOverflow, false, 'settings: zero horizontal overflow');
  assert.equal(settingsRetryFocus.neutralZeroBlue, true, 'settings: retry focus must be neutral zero-blue');
  assert.equal(settingsRetryFocus.boxShadow, 'none', 'settings: retry focus boxShadow must be none');
  assert.equal(settingsRowFocus.neutralZeroBlue, true, 'settings: offline row focus must be neutral zero-blue');
  assert.equal(settingsRowFocus.boxShadow, 'none', 'settings: offline row focus boxShadow must be none');
  assert.ok(settingsAfterCalls > settingsBeforeCalls, 'settings: clicking retry must trigger refresh');

  // Verify English i18n copy end-to-end
  await open('offline', 'light', 'en-US');
  await page.locator('.bot-usage-button').waitFor();
  await page.locator('.bot-usage-button').evaluate(button => button.click());
  const enModal = page.locator('.usage-quota-modal');
  await enModal.waitFor();
  await enModal.locator('.usage-quota-nav-row[data-channel-id="antigravity"]').evaluate(button => button.click());
  await enModal.locator('.quota-offline-panel').getByText('Check again', { exact: true }).waitFor();
  await enModal.locator('.quota-offline-hint').getByText('Unable to read live quota for this channel. Check your network or local sign-in and try again.', { exact: true }).waitFor();
  await enModal.locator('.usage-quota-ledger-empty').getByText('Spend and token trends remain available by engine in Overview.', { exact: true }).waitFor();

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);

  const report = {
    item: 378,
    viewport: { width, height },
    windowVisible: modalThemes.paper.windowVisible || modalThemes.obsidian.windowVisible || settingsWindowState.windowVisible,
    windowFocused: modalThemes.paper.windowFocused || modalThemes.obsidian.windowFocused || settingsWindowState.windowFocused,
    pageErrors,
    consoleErrors,
    modal: modalThemes,
    settings: {
      ...settingsWindowState,
      ...settingsMetrics,
      retryFocus: settingsRetryFocus,
      rowFocus: settingsRowFocus,
      retryRefreshDelta: settingsAfterCalls - settingsBeforeCalls,
      screenshotPath: settingsScreenshotPath,
    },
    i18nVerified: {
      zhCN: true,
      enUS: true,
    },
  };

  if (outDir) {
    await writeFile(
      path.join(outDir, 'item-378-visual-report.json'),
      `${JSON.stringify(report, null, 2)}\n`,
    );
  }
});
