import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installFooterStressFixture() {
  const params = new URLSearchParams(location.search);
  const locale = params.get('lang') || 'zh-CN';
  const theme = params.get('theme') || 'dark';
  const observedAt = new Date().toISOString();
  const reset = minutes => String(Math.floor(Date.now() / 1000 + minutes * 60));

  localStorage.setItem('peer.projectAgent.botListWidth', '240');
  localStorage.setItem('peer.usage.local-logs', JSON.stringify(['codex', 'claude_code']));

  const settings = {
    appearance: { mode: theme, windowMaterial: 'solid' },
    projectAgent: { shell: 'bots' },
  };

  const provider = (name, id, authMethod = 'api_key') => ({
    id, groupId: id, provider: id, channelId: id, name, model: id, enabled: true, apiKeyConfigured: true,
    accountUsageRevision: `stress-${id}`, authMethod,
  });

  // 7 active channels (with quotas/balances) so the left nav list overflows and scrolls independently.
  const providers = [
    provider('Codex', 'codex', 'oauth_chatgpt'),
    provider('Claude Code', 'claude-code', 'api_key'),
    provider('OpenCode Go', 'opencode-go', 'api_key'),
    provider('GLM Coding Plan', 'glm-coding-plan-cn', 'api_key'),
    provider('Grok', 'grok', 'oauth_grok'),
    provider('DeepSeek', 'deepseek', 'api_key'),
    { ...provider('OpenRouter', 'peer', 'api_key'), spendBudget: { enabled: true } },
  ];

  const l1 = {
    source: 'peer', status: 'observed', freshness: 'current', observedAt,
    coverage: { files: 1, scannedBytes: 0, damagedLines: 0, gaps: 0, partial: false },
    page: { rows: [], totals: {}, nextOffset: null },
  };
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };

  // Distribute 30-day totals to match real-machine pressure numbers:
  // USD API actual = $96.26, CNY API actual = ¥207.84, Subscription reference = $3,554.84.
  const weights = [
    35, 22, 18, 48, 30, 24, 55, 40, 62, 25,
    44, 78, 66, 115, 52, 85, 74, 142, 96, 118,
    132, 70, 58, 42, 68, 92, 115, 188, 240, 135,
  ];
  const weightSum = weights.reduce((sum, w) => sum + w, 0);
  const splitExact = (totalCents) => {
    const raw = weights.map(w => Math.floor((totalCents * w) / weightSum));
    const remainder = totalCents - raw.reduce((sum, v) => sum + v, 0);
    raw[raw.length - 1] += remainder;
    return raw.map(cents => cents / 100);
  };
  const usdDays = splitExact(9626);
  const cnyDays = splitExact(20784);
  const subDays = splitExact(355484);

  const daily = weights.map((weight, index) => {
    const usd = usdDays[index];
    const cny = cnyDays[index];
    const subUsd = subDays[index];
    const codexSub = Math.round(subUsd * 58) / 100;
    const claudeSub = Math.round((subUsd - codexSub) * 100) / 100;
    const peerTokens = weight * 260_000;
    const codexTokens = weight * 410_000;
    const claudeTokens = weight * 190_000;
    const peerSessions = Math.max(1, Math.round(weight / 28));
    const codexSessions = Math.max(1, Math.round(weight / 35));
    const claudeSessions = Math.max(1, Math.round(weight / 42));
    const bySource = {
      peer: {
        inputTokens: peerTokens * 0.2, totalTokens: peerTokens, outputTokens: peerTokens * 0.15,
        cacheReadTokens: peerTokens * 0.65, cacheWriteTokens: 0,
        sessions: peerSessions, observations: peerSessions * 2,
        estimatedCostUsd: usd, apiActualByCurrency: { USD: usd, CNY: cny }, missingPrices: 0,
      },
      codex: {
        inputTokens: codexTokens * 0.2, totalTokens: codexTokens, outputTokens: codexTokens * 0.15,
        cacheReadTokens: codexTokens * 0.65, cacheWriteTokens: 0,
        sessions: codexSessions, observations: codexSessions * 2,
        estimatedCostUsd: null, subscriptionEquivalentByCurrency: { USD: codexSub }, missingPrices: 0,
      },
      claude_code: {
        inputTokens: claudeTokens * 0.2, totalTokens: claudeTokens, outputTokens: claudeTokens * 0.15,
        cacheReadTokens: claudeTokens * 0.65, cacheWriteTokens: 0,
        sessions: claudeSessions, observations: claudeSessions * 2,
        estimatedCostUsd: null, subscriptionEquivalentByCurrency: { USD: claudeSub }, missingPrices: 0,
      },
    };
    return {
      date: new Date(Date.UTC(2026, 10, 10 + index)).toISOString().slice(0, 10),
      totalTokens: peerTokens + codexTokens + claudeTokens,
      estimatedCostUsd: usd,
      apiActualByCurrency: { USD: usd, CNY: cny },
      subscriptionEquivalentByCurrency: { USD: subUsd },
      costByCurrency: { USD: usd + subUsd, CNY: cny },
      sessions: peerSessions + codexSessions + claudeSessions,
      observations: (peerSessions + codexSessions + claudeSessions) * 2,
      missingPrices: 0,
      bySource,
    };
  });

  // 2 local runtime engines rendered under the "本机引擎" section in the left sidebar.
  const runtimeQuotaChannels = [
    {
      channelId: 'cursor',
      sourceKind: 'runtime',
      freshness: 'unavailable',
      refreshFailure: 'not_logged_in',
      windows: [],
    },
    {
      channelId: 'antigravity',
      sourceKind: 'runtime',
      freshness: 'unavailable',
      refreshFailure: 'not_logged_in',
      windows: [],
    },
  ];

  const quotas = groupId => {
    const win = (name, remainingPercent, minutes, runtimeKind) => ({
      window: { window: name, remainingPercent, resetsAt: reset(minutes), runtimeKind },
    });
    if (groupId === 'codex') return [win('5h', 18, 134, 'codex'), win('weekly', 62, 4120, 'codex')];
    if (groupId === 'claude-code') return [win('session', 44, 184, 'claude_code'), win('weekly', 71, 5940, 'claude_code')];
    if (groupId === 'opencode-go') return [
      { id: '5h', remainingPercent: 84, reset: reset(194) },
      { id: 'weekly', remainingPercent: 37, reset: reset(1380) },
      { id: 'monthly', remainingPercent: 66, reset: reset(7380) },
    ];
    if (groupId === 'glm-coding-plan-cn') return [win('计划请求', 96, 194), win('计划 Token', 92, 3160)];
    if (groupId === 'grok') return [win('monthly', 88, 3840)];
    return [];
  };

  const bots = [
    ['fixture-peer', 'Peer', 'circle', 'grey', 'global', '已就绪'],
    ['fixture-dev', 'peer-dev', 'star', 'teal', 'project', '额度弹窗回归验证'],
  ].map(([workspaceId, displayName, shape, color, kind, preview]) => ({
    workspaceId,
    profile: { workspaceId, displayName, kind, avatar: { kind: 'generated', shape, color, variant: 0, neck: 'none' } },
    state: { running: 0, needsYou: 0, unread: 0 },
    activeSessions: [],
    preview,
    lastActiveAt: observedAt,
  }));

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
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, teams: [] }),
    updaterGetStatus: async () => ({
      currentVersion: '0.1.0-rc.55', availableVersion: '0.1.0-rc.55', channel: 'beta', preference: 'auto', enabled: true, phase: 'idle',
    }),
    llmListProviders: async () => providers.map(item => ({ ...item })),
    usageGetSnapshot: async query => {
      const group = query.filters?.groupId;
      const { localLogs = [] } = query;
      const windows = quotas(group);
      const l4 = group === 'peer' ? {
        status: 'observed', currency: 'USD', warning: null,
        budget: { localBudget: { estimatedSpendUsd: '14.82', effectiveLimitUsd: '50', percentUsed: 29.64, coverage: 'complete' } },
      } : group === 'deepseek' ? {
        status: 'unavailable', vendor: { status: 'observed', balances: [{ currency: 'CNY', total: '186.20' }] },
      } : group ? { ...unavailable, vendor: { ...unavailable, missingReason: 'endpoint_not_supported' } } : unavailable;
      return {
        schemaVersion: 1,
        catalogVersion: '2026-12-05',
        observedAt,
        account: null,
        l1,
        l2: localLogs.map(source => ({ source, observation: { ...l1, source } })),
        l3: windows.length ? { status: 'observed', source: group === 'opencode-go' ? 'official_api' : 'official_subscription', observedAt, windows } : unavailable,
        l4,
        interruptions: [],
        ...(!group ? { quotaChannels: runtimeQuotaChannels } : {}),
        ...(query.includeDaily ? { daily } : {}),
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

function measureFooterGeometry() {
  const modal = document.querySelector('.usage-quota-modal');
  const nav = modal.querySelector('.usage-quota-nav');
  const navHead = modal.querySelector('.usage-quota-nav-head');
  const navList = modal.querySelector('.usage-quota-nav-list');
  const footer = modal.querySelector('.usage-quota-total');
  const primary = footer.querySelector('.usage-quota-total-primary');
  const subText = footer.querySelector('.usage-quota-total-sub');
  const settingsBtn = footer.querySelector('.usage-quota-settings');
  const content = modal.querySelector('.usage-quota-content');
  const activity = modal.querySelector('.usage-quota-activity');

  const rectOf = el => {
    const r = el.getBoundingClientRect();
    return {
      x: Math.round(r.x * 100) / 100,
      y: Math.round(r.y * 100) / 100,
      width: Math.round(r.width * 100) / 100,
      height: Math.round(r.height * 100) / 100,
      top: Math.round(r.top * 100) / 100,
      bottom: Math.round(r.bottom * 100) / 100,
      left: Math.round(r.left * 100) / 100,
      right: Math.round(r.right * 100) / 100,
    };
  };

  const modalRect = rectOf(modal);
  const footerRect = rectOf(footer);
  const primaryRect = rectOf(primary);
  const subTextRect = rectOf(subText);
  const settingsBtnRect = rectOf(settingsBtn);

  const footerStyle = getComputedStyle(footer);
  const navStyle = getComputedStyle(nav);
  const navListStyle = getComputedStyle(navList);
  const subStyle = getComputedStyle(subText);

  // Exercise independent scrolling of the channel list and verify footer stays pinned.
  const initialNavScrollTop = navList.scrollTop;
  const maxNavScroll = navList.scrollHeight - navList.clientHeight;
  navList.scrollTop = Math.min(80, Math.max(0, maxNavScroll));
  const afterNavScrollTop = navList.scrollTop;
  const footerRectAfterNavScroll = rectOf(footer);
  navList.scrollTop = 0;

  // Scroll right content pane to bottom and verify bottom breathing room below the chart.
  const initialContentScrollTop = content.scrollTop;
  content.scrollTop = content.scrollHeight;
  const contentBottomGap = Math.round((modalRect.bottom - activity.getBoundingClientRect().bottom) * 100) / 100;
  content.scrollTop = initialContentScrollTop;

  // Check WCAG contrast of footer text.
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  const luminance = () => {
    const linear = [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3).map(channel => {
      const value = channel / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
  };
  const contrastOf = (el) => {
    const surfaces = [];
    for (let node = el; node; node = node.parentElement) {
      surfaces.unshift(getComputedStyle(node).backgroundColor);
      if (node === modal) break;
    }
    ctx.clearRect(0, 0, 1, 1);
    for (const surface of surfaces) {
      ctx.fillStyle = surface;
      ctx.fillRect(0, 0, 1, 1);
    }
    const bg = luminance();
    ctx.fillStyle = getComputedStyle(el).color;
    ctx.fillRect(0, 0, 1, 1);
    const fg = luminance();
    return Math.round(((Math.max(bg, fg) + 0.05) / (Math.min(bg, fg) + 0.05)) * 100) / 100;
  };

  const subTextRange = document.createRange();
  subTextRange.selectNodeContents(subText);
  const subTextLineCount = subTextRange.getClientRects().length;

  return {
    viewport: { width: innerWidth, height: innerHeight },
    activeChannels: modal.querySelectorAll('.usage-quota-nav-list .usage-quota-nav-row:not([data-freshness="unavailable"])').length,
    offlineEngines: modal.querySelectorAll('.usage-quota-nav-list .usage-quota-nav-row[data-freshness="unavailable"]').length,
    modalRect,
    navHeadHeight: Math.round(navHead.getBoundingClientRect().height * 100) / 100,
    footerRect,
    primaryRect,
    subTextRect,
    settingsBtnRect,
    primaryText: primary.textContent.trim(),
    subText: subText.textContent.trim(),
    subTextLineCount,
    subTextContrast: contrastOf(subText),
    footer: {
      clientHeight: footer.clientHeight,
      scrollHeight: footer.scrollHeight,
      clientWidth: footer.clientWidth,
      scrollWidth: footer.scrollWidth,
      flexGrow: footerStyle.flexGrow,
      flexShrink: footerStyle.flexShrink,
      overflowY: footerStyle.overflowY,
    },
    nav: {
      overflowY: navStyle.overflowY,
      overflowX: navStyle.overflowX,
    },
    navList: {
      clientHeight: navList.clientHeight,
      scrollHeight: navList.scrollHeight,
      overflowY: navListStyle.overflowY,
      initialScrollTop: initialNavScrollTop,
      afterScrollTop: afterNavScrollTop,
      scrollable: navList.scrollHeight > navList.clientHeight,
    },
    subStyle: {
      whiteSpace: subStyle.whiteSpace,
      overflowWrap: subStyle.overflowWrap,
      lineHeight: subStyle.lineHeight,
      fontSize: subStyle.fontSize,
    },
    footerPinnedDuringNavScroll:
      Math.abs(footerRect.top - footerRectAfterNavScroll.top) < 0.5
      && Math.abs(footerRect.bottom - footerRectAfterNavScroll.bottom) < 0.5
      && Math.abs(footerRect.height - footerRectAfterNavScroll.height) < 0.5,
    contentBottomGap,
  };
}

test('UsageQuotaModal pins multi-currency totals footer without clipping in compact hidden Electron themes', { timeout: 120_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.CI = 'false';

  const width = 1180;
  const height = 700;
  const { app, page, open } = await openCraftFixture(
    t,
    "import './renderer/src/main.tsx';",
    installFooterStressFixture,
    { width, height },
  );
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: 'reduce' });

  const outDir = process.env.PEER_USAGE_FOOTER_OUT_DIR;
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

  const themes = {};
  for (const [theme, slug] of [['dark', 'obsidian'], ['light', 'paper']]) {
    await open('stress', theme, 'zh-CN');
    const trigger = page.locator('.bot-usage-button');
    await trigger.waitFor();
    await page.locator(`html[data-theme="${theme}"]`).waitFor();
    await trigger.evaluate(button => button.click());

    const modal = page.locator('.usage-quota-modal');
    await modal.waitFor();
    await modal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
    await modal.locator('.usage-quota-total-primary').getByText('$96.26', { exact: true }).waitFor();
    await modal.locator('.usage-quota-total-sub').getByText('+ ¥207.84 · 订阅参考 ≈ $3,554.84', { exact: true }).waitFor();
    await page.evaluate(() => document.fonts.ready);

    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return {
        windowVisible: win.isVisible(),
        windowFocused: win.isFocused(),
      };
    });

    const metrics = await page.evaluate(measureFooterGeometry);

    // Hard quantitative assertions
    assert.equal(windowState.windowVisible, false, `${slug}: Electron window must stay hidden`);
    assert.equal(windowState.windowFocused, false, `${slug}: Electron window must stay unfocused`);
    assert.equal(metrics.activeChannels, 7, `${slug}: expected 7 active channels`);
    assert.equal(metrics.offlineEngines, 2, `${slug}: expected 2 local engines`);
    assert.equal(metrics.primaryText, '$96.26');
    assert.equal(metrics.subText, '+ ¥207.84 · 订阅参考 ≈ $3,554.84');

    assert.ok(
      metrics.footerRect.bottom <= metrics.modalRect.bottom - 1,
      `${slug}: footerRect.bottom (${metrics.footerRect.bottom}) must be <= modalRect.bottom - 1 (${metrics.modalRect.bottom - 1})`,
    );
    assert.ok(
      metrics.subTextRect.bottom <= metrics.footerRect.bottom - 8,
      `${slug}: subTextRect.bottom (${metrics.subTextRect.bottom}) must be <= footerRect.bottom - 8 (${metrics.footerRect.bottom - 8})`,
    );
    assert.ok(
      metrics.subTextRect.bottom <= metrics.modalRect.bottom - 8,
      `${slug}: subTextRect.bottom (${metrics.subTextRect.bottom}) must be <= modalRect.bottom - 8 (${metrics.modalRect.bottom - 8})`,
    );
    assert.ok(
      metrics.settingsBtnRect.bottom <= metrics.footerRect.bottom - 8,
      `${slug}: settingsBtnRect.bottom (${metrics.settingsBtnRect.bottom}) must be <= footerRect.bottom - 8 (${metrics.footerRect.bottom - 8})`,
    );
    assert.ok(
      metrics.footer.scrollHeight <= metrics.footer.clientHeight,
      `${slug}: footer vertical overflow (${metrics.footer.scrollHeight} > ${metrics.footer.clientHeight})`,
    );
    assert.ok(
      metrics.footer.scrollWidth <= metrics.footer.clientWidth,
      `${slug}: footer horizontal overflow (${metrics.footer.scrollWidth} > ${metrics.footer.clientWidth})`,
    );
    assert.equal(metrics.navList.scrollable, true, `${slug}: left channel list must be scrollable under 7 channels + 2 engines`);
    assert.ok(metrics.navList.afterScrollTop > 0, `${slug}: left channel list must scroll independently`);
    assert.equal(metrics.footerPinnedDuringNavScroll, true, `${slug}: totals footer must remain pinned while channel list scrolls`);
    assert.ok(metrics.subTextContrast >= 4.5, `${slug}: subText contrast (${metrics.subTextContrast}) must be >= 4.5`);
    assert.ok(metrics.contentBottomGap >= 16, `${slug}: right content bottom gap (${metrics.contentBottomGap}) must be >= 16px`);

    let screenshotPath = null;
    if (outDir && cdp) {
      const { data } = await cdp.send('Page.captureScreenshot', {
        format: 'png',
        fromSurface: true,
        captureBeyondViewport: true,
        clip: { x: 0, y: 0, width, height, scale: 1 },
      });
      screenshotPath = path.join(outDir, `item-353-usage-footer-${slug}.png`);
      await writeFile(screenshotPath, Buffer.from(data, 'base64'));
    }

    themes[slug] = {
      ...windowState,
      ...metrics,
      screenshotPath,
    };
  }

  // Also verify multi-line wrapping with longer English copy does not clip or overflow.
  await open('stress', 'dark', 'en-US');
  const enTrigger = page.locator('.bot-usage-button');
  await enTrigger.waitFor();
  await enTrigger.evaluate(button => button.click());
  const enModal = page.locator('.usage-quota-modal');
  await enModal.waitFor();
  await enModal.locator('.usage-quota-refresh[aria-disabled="false"]').waitFor();
  await enModal.locator('.usage-quota-total-sub').getByText('+ ¥207.84 · Subscription reference ≈ $3,554.84', { exact: true }).waitFor();
  await page.evaluate(() => document.fonts.ready);
  const enMetrics = await page.evaluate(measureFooterGeometry);
  assert.ok(enMetrics.subTextLineCount >= 2, `en-US subText should wrap cleanly onto multiple lines, got ${enMetrics.subTextLineCount}`);
  assert.ok(enMetrics.footerRect.bottom <= enMetrics.modalRect.bottom - 1);
  assert.ok(enMetrics.subTextRect.bottom <= enMetrics.footerRect.bottom - 8);
  assert.ok(enMetrics.subTextRect.bottom <= enMetrics.modalRect.bottom - 8);
  assert.ok(enMetrics.footer.scrollHeight <= enMetrics.footer.clientHeight);
  assert.ok(enMetrics.footer.scrollWidth <= enMetrics.footer.clientWidth);
  assert.equal(enMetrics.footerPinnedDuringNavScroll, true);

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);

  const report = {
    item: 353,
    viewport: { width, height },
    windowVisible: themes.obsidian.windowVisible && themes.paper.windowVisible,
    windowFocused: themes.obsidian.windowFocused || themes.paper.windowFocused,
    pageErrors,
    consoleErrors,
    themes,
    enMultiLineWrap: {
      subText: enMetrics.subText,
      subTextLineCount: enMetrics.subTextLineCount,
      footerRect: enMetrics.footerRect,
      subTextRect: enMetrics.subTextRect,
      footer: enMetrics.footer,
      footerPinnedDuringNavScroll: enMetrics.footerPinnedDuringNavScroll,
    },
  };

  if (outDir) {
    await writeFile(
      path.join(outDir, 'item-353-usage-footer-report.json'),
      `${JSON.stringify(report, null, 2)}\n`,
    );
  }
});
