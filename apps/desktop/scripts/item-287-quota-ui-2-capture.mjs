import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const outputDir = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-287-quota-ui-2';

function installUnifiedFixture() {
  const params = new URLSearchParams(location.search);
  const locale = params.get('lang') || 'zh-CN';
  const observedAt = new Date().toISOString();
  const hours = value => new Date(Date.now() + value * 60 * 60 * 1000).toISOString();
  const settings = { appearance: { mode: params.get('theme'), windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const provider = (name, id, channelId, authMethod) => ({
    id, groupId: id, provider: id, channelId, name, model: channelId, enabled: true, apiKeyConfigured: true,
    accountUsageRevision: `renderer-${id}`, authMethod, connectionState: 'available',
    oauthStatus: authMethod.startsWith('oauth') ? { status: 'connected' } : undefined,
  });
  const providers = [
    provider('ChatGPT 订阅', 'chatgpt', 'openai', 'oauth_chatgpt'),
    provider('Grok', 'grok', 'grok', 'api_key'),
    provider('GLM Coding Plan', 'glm', 'glm-coding-plan-cn', 'api_key'),
    provider('OpenCode Go', 'opencode', 'opencode-go', 'api_key'),
    provider('DeepSeek', 'deepseek', 'deepseek', 'api_key'),
  ];
  const quotaWindow = (id, kind, label, remainingPercent, resetHours) => ({
    id, kind, label, remainingPercent, available: true, resetsAt: hours(resetHours),
  });
  const channels = {
    chatgpt: {
      channelId: 'openai', sourceKind: 'provider', planTier: 'Pro', freshness: 'fresh',
      credits: { hasCredits: true, unlimited: false, balance: 4739, resetTokensRemaining: 2 },
      windows: [quotaWindow('weekly', 'weekly', undefined, 0, 30)],
    },
    grok: {
      channelId: 'grok', sourceKind: 'provider', freshness: 'fresh',
      windows: [quotaWindow('weekly', 'weekly', undefined, 64, 40)],
    },
    glm: {
      channelId: 'glm-coding-plan-cn', sourceKind: 'provider', planTier: 'Max', freshness: 'fresh',
      windows: [
        quotaWindow('5h', 'rolling_5h', undefined, 72, 6),
        quotaWindow('weekly', 'weekly', undefined, 40, 24 * 6 + 1),
      ],
    },
    opencode: {
      channelId: 'opencode-go', sourceKind: 'provider', freshness: 'fresh',
      windows: [
        quotaWindow('5h', 'rolling_5h', undefined, 91, 4),
        quotaWindow('weekly', 'weekly', undefined, 70, 20),
        quotaWindow('monthly', 'monthly', undefined, 88, 200),
      ],
    },
    deepseek: {
      channelId: 'deepseek', sourceKind: 'provider', freshness: 'fresh', windows: [],
      balances: [{ currency: 'CNY', total: '764.46', paid: '700.00', granted: '64.46' }],
    },
  };
  const runtime = [
    {
      channelId: 'cursor', sourceKind: 'runtime', planTier: 'Ultra', freshness: 'fresh',
      windows: [
        quotaWindow('cursor-models', 'model_pool', 'Cursor Models', 80, 10),
        quotaWindow('other-models', 'model_pool', 'Other Models', 6, 10),
        quotaWindow('30d', 'monthly', undefined, 90, 200),
      ],
    },
    {
      channelId: 'antigravity', sourceKind: 'runtime', freshness: 'fresh',
      windows: ['Gemini 周', 'Gemini 5h', 'Claude/GPT 周', 'Claude/GPT 5h'].map((label, index) => quotaWindow(
        `bucket-${index}`, 'model_pool', label, 80 - index, 12,
      )),
    },
    {
      channelId: 'claude-code', sourceKind: 'runtime', freshness: 'unavailable', refreshFailure: 'not_logged_in', windows: [],
    },
  ];
  const l1 = {
    source: 'peer', status: 'observed', freshness: 'current', observedAt,
    coverage: { files: 1, scannedBytes: 0, damagedLines: 0, gaps: 0, partial: false },
    page: { rows: [], totals: {}, nextOffset: null },
  };
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };
  const metrics = {
    inputTokens: 0, outputTokens: 0, totalTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0,
    observations: 0, sessions: 0, turns: 0, providerRequestCount: 0, unknownRequestCounts: 0, missingPrices: 0,
  };
  const activity = {
    totals: metrics, byModel: [], byBot: [], byRuntime: [], byRole: [], byChannel: [],
    interval: 'day', trend: [], unverifiedLocal: {},
  };
  const bots = [{
    workspaceId: 'fixture-peer',
    profile: { workspaceId: 'fixture-peer', displayName: 'Peer', kind: 'global', avatar: { kind: 'generated', shape: 'circle', color: 'grey', variant: 0, neck: 'none' } },
    state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview: '额度总览', lastActiveAt: observedAt,
  }];
  const stub = () => {
    const call = async () => ({ ok: false, items: [], conversations: [], workspaces: [], code: 'DAEMON_REQUIRED' });
    return new Proxy(call, {
      get(target, key) {
        if (key === 'then') return undefined;
        if (typeof key === 'string' && (key.startsWith('on') || key === 'subscribe')) return () => () => {};
        if (Reflect.has(target, key)) return Reflect.get(target, key);
        const nested = stub();
        target[key] = nested;
        return nested;
      },
    });
  };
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
      currentVersion: '0.1.0-rc.55', availableVersion: null, channel: 'beta', preference: 'auto', enabled: false, phase: 'idle',
    }),
    llmListProviders: async () => providers.map(item => ({ ...item })),
    llmListProviderGroups: async () => providers.map(item => ({ ...item })),
    llmGetSubscriptionQuota: async () => ({ success: true, accountUsageRevision: 'renderer-chatgpt', fetchedAt: observedAt, windows: [], balances: [] }),
    usageGetSnapshot: async query => {
      const group = query.filters?.groupId;
      const quotaChannels = group ? [channels[group]].filter(Boolean) : query.refreshRuntime ? runtime : [];
      return {
        schemaVersion: 1, catalogVersion: '2026-12-09', observedAt, account: null,
        l1, l2: [], interruptions: [],
        l3: group === 'chatgpt'
          ? { status: 'observed', source: 'official_subscription', freshness: 'fresh', observedAt, windows: [
            { window: { window: 'weekly', remainingPercent: 0, resetsAt: hours(30) } },
            { id: 'glm-0', remainingPercent: 40, resetsAt: hours(6) },
          ] }
          : group ? { status: 'observed', source: 'official_subscription', freshness: 'fresh', observedAt, windows: [] } : unavailable,
        l4: group === 'chatgpt'
          ? { status: 'unavailable', missingReason: 'no_observation' }
          : group ? { status: 'observed', vendor: { status: 'observed', freshness: 'fresh', balances: [] } } : unavailable,
        quotaChannels,
        ...(query.includeDaily ? { daily: [] } : {}),
        ...(query.includeActivity ? { activity } : {}),
      };
    },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      if (typeof key === 'string' && key.startsWith('on')) return () => () => {};
      return stub();
    },
  });
}

function measureQuota(scope) {
  const root = document.querySelector(scope);
  const text = root?.innerText ?? '';
  const cards = [...(root?.querySelectorAll('.quota-channel-card') ?? [])].map(card => ({
    id: card.getAttribute('data-channel-id'),
    tone: card.getAttribute('data-tone'),
    hidden: card.getAttribute('data-hidden-count'),
    text: card.innerText,
    subs: [...card.querySelectorAll('.quota-channel-sub-name')].map(item => item.textContent?.trim() ?? ''),
    brand: card.querySelectorAll('svg, img, .provider-brand-vector').length,
  }));
  const nav = [...(root?.querySelectorAll('.usage-quota-nav-row[data-channel-id]') ?? [])].map(row => ({
    id: row.getAttribute('data-channel-id'),
    text: row.innerText,
    brand: row.querySelectorAll('svg, img, .provider-brand-vector').length,
  }));
  return {
    dots: root?.querySelectorAll('.quota-channel-dot').length ?? 0,
    hint: root?.querySelector('.usage-quota-head-hint')?.textContent?.trim() ?? '',
    text,
    cards,
    nav,
  };
}

test('capture hidden Item 287 quota screenshots', { timeout: 300_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.CI = 'false';
  await mkdir(outputDir, { recursive: true });
  const { app, page, open } = await openCraftFixture(
    t, "import './renderer/src/main.tsx';", installUnifiedFixture, { width: 1440, height: 1200 },
  );
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', error => pageErrors.push(String(error)));
  page.on('console', message => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.setViewportSize({ width: 1440, height: 1200 });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 1200, deviceScaleFactor: 1, mobile: false });
  const windowState = () => app.evaluate(({ BrowserWindow }) => {
    const windows = BrowserWindow.getAllWindows();
    return { count: windows.length, visible: windows.some(win => win.isVisible()), focused: windows.some(win => win.isFocused()) };
  });
  const click = locator => locator.evaluate(button => button.click());
  async function ready(theme) {
    await open('unified-287', theme);
    await page.locator('.bot-usage-button').or(page.locator('.peer-recovery-details')).waitFor();
    const recovery = page.locator('.peer-recovery-details pre');
    if (await recovery.count()) throw new Error(await recovery.textContent() ?? 'renderer recovery');
    await page.locator('.brand-startup-loader').waitFor({ state: 'detached', timeout: 30_000 });
    await page.locator(`html[data-theme="${theme}"]`).waitFor();
  }
  async function shot(name) {
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', fromSurface: true });
    await writeFile(path.join(outputDir, name), Buffer.from(data, 'base64'));
  }
  async function showModal() {
    await click(page.locator('.bot-usage-button'));
    await page.locator('.usage-quota-modal').waitFor();
    await page.locator('.quota-channel-card[data-channel-id="deepseek"]').waitFor({ timeout: 20_000 });
  }

  const hidden = await windowState();
  assert.equal(hidden.visible, false);
  assert.equal(hidden.focused, false);

  await ready('light');
  await showModal();
  const overview = await page.evaluate(measureQuota, '.usage-quota-modal');
  const cursorRow = await page.locator('.quota-channel-card[data-channel-id="cursor"] .quota-channel-name-row').evaluate(row => ({
    gap: getComputedStyle(row).gap,
    tier: row.querySelector('.quota-plan-tier')?.textContent ?? '',
  }));
  assert.equal(cursorRow.gap, '4px');
  assert.equal(cursorRow.tier, '· Ultra');
  assert.equal(await page.locator('.quota-channel-card[data-channel-id="glm-coding-plan-cn"] .quota-plan-tier').textContent(), '· Max');
  await shot('01-quota-modal-overview-paper.png');
  await click(page.locator('.quota-channel-card[data-channel-id="openai"]'));
  await page.getByText('可用积分').waitFor();
  const drill = await page.evaluate(measureQuota, '.usage-quota-modal');
  await shot('03-quota-modal-codex-credits-paper.png');

  await ready('dark');
  await showModal();
  await shot('02-quota-modal-overview-obsidian.png');
  await click(page.getByRole('button', { name: '完整统计与预算' }));
  await page.locator('.usage-quota-modal').waitFor({ state: 'detached' });
  await page.locator('.usage-settings').waitFor();
  await page.waitForFunction(() => [...document.querySelectorAll('.usage-heading-actions button')]
    .some(button => button.textContent?.includes('刷新') && !button.disabled));
  await click(page.locator('.usage-heading-actions').getByRole('button', { name: '刷新', exact: true }));
  await page.locator('.usage-settings .quota-channel-card[data-channel-id="deepseek"]').waitFor({ timeout: 20_000 });
  await page.locator('.usage-settings .quota-channel-card[data-channel-id="cursor"]').waitFor();
  await page.locator('[data-usage-channels]').evaluate(section => section.scrollIntoView({ block: 'start' }));
  const settings = await page.evaluate(measureQuota, '.usage-settings');
  await shot('04-settings-usage-stats-obsidian.png');

  await ready('light');
  await showModal();
  await click(page.getByRole('button', { name: '完整统计与预算' }));
  await page.locator('.usage-settings').waitFor();
  await click(page.locator('[data-settings-section="providers"]'));
  await click(page.locator('[data-llm-group-id="chatgpt"]'));
  await click(page.getByRole('tab', { name: '额度与用量' }));
  await page.getByText('可用积分').waitFor({ timeout: 20_000 });
  await page.locator('.account-usage').evaluate(section => section.scrollIntoView({ block: 'center' }));
  const provider = await page.evaluate(measureQuota, '.account-usage');
  assert.equal(await page.locator('.account-usage .usage-official-window').count(), 0);
  assert.doesNotMatch(provider.text, /暂无观测|no_observation|glm-0/);
  assert.equal(await page.locator('.account-usage .quota-plan-tier').textContent(), '· Pro');
  await shot('05-provider-usage-tab-paper.png');
  async function providerUsage(groupId, readyText) {
    await click(page.locator(`[data-llm-group-id="${groupId}"]`));
    await click(page.getByRole('tab', { name: '额度与用量' }));
    await page.locator('.account-usage').getByText(readyText).waitFor({ timeout: 20_000 });
    return page.evaluate(measureQuota, '.account-usage');
  }
  const glmTab = await providerUsage('glm', '5h 窗口');
  assert.match(glmTab.text, /Max/);
  assert.match(glmTab.text, /5h 窗口/);
  assert.match(glmTab.text, /每周窗口/);
  assert.match(glmTab.text, /72%/);
  assert.match(glmTab.text, /40%/);
  assert.match(glmTab.text, /后重置/);
  assert.doesNotMatch(glmTab.text, /额度窗口/);
  const goTab = await providerUsage('opencode', '每月窗口');
  assert.match(goTab.text, /5h 窗口/);
  assert.match(goTab.text, /每周窗口/);
  assert.match(goTab.text, /每月窗口/);
  assert.match(goTab.text, /91%/);
  assert.match(goTab.text, /70%/);
  assert.match(goTab.text, /88%/);
  assert.match(goTab.text, /后重置/);
  assert.doesNotMatch(goTab.text, /额度窗口/);

  const closed = await windowState();
  assert.equal(closed.visible, false, JSON.stringify(closed));
  assert.equal(closed.focused, false, JSON.stringify(closed));

  const chatgpt = overview.cards.find(card => card.id === 'openai');
  const cursor = overview.cards.find(card => card.id === 'cursor');
  const antigravity = overview.cards.find(card => card.id === 'antigravity');
  const grok = overview.cards.find(card => card.id === 'grok');
  const glm = overview.cards.find(card => card.id === 'glm-coding-plan-cn');
  const opencode = overview.cards.find(card => card.id === 'opencode-go');
  const deepseek = overview.cards.find(card => card.id === 'deepseek');
  assert.equal(overview.dots, 0);
  assert.ok(overview.cards.every(card => card.brand > 0));
  assert.ok(overview.nav.every(row => row.brand > 0));
  assert.ok(overview.cards.reduce((sum, card) => sum + card.brand, 0) >= overview.cards.length);
  assert.equal(overview.hint, '一渠道一卡 · 7 个活跃渠道（含 2 个本机引擎）· 短板优先排序');
  assert.doesNotMatch(overview.text, /glm-0|glm-1|\bcredits\b/);
  assert.equal(deepseek?.subs.includes('余额'), false);
  assert.equal(chatgpt?.tone, 'warn');
  for (const token of ['Pro', '4,739', '每周', '后重置']) assert.match(chatgpt?.text ?? '', new RegExp(token));
  for (const token of ['Ultra', 'Cursor Models', 'Other Models']) assert.match(cursor?.text ?? '', new RegExp(token));
  assert.equal(antigravity?.hidden, '0');
  assert.equal(antigravity?.subs.length, 4);
  assert.match(grok?.text ?? '', /后重置/);
  assert.match(glm?.text ?? '', /后重置/);
  assert.deepEqual(glm?.subs, ['5h 窗口', '每周窗口']);
  assert.deepEqual(opencode?.subs, ['5h 窗口', '每周窗口', '每月窗口']);
  assert.match(glm?.text ?? '', /72%/);
  assert.match(glm?.text ?? '', /40%/);
  assert.match(opencode?.text ?? '', /91%/);
  assert.match(opencode?.text ?? '', /70%/);
  assert.match(opencode?.text ?? '', /88%/);
  assert.match(opencode?.text ?? '', /后重置/);
  for (const card of [glm, opencode]) assert.doesNotMatch(card?.text ?? '', /额度窗口/);
  const settingsGlm = settings.cards.find(card => card.id === 'glm-coding-plan-cn');
  const settingsGo = settings.cards.find(card => card.id === 'opencode-go');
  assert.deepEqual(settingsGlm?.subs, ['5h 窗口', '每周窗口']);
  assert.deepEqual(settingsGo?.subs, ['5h 窗口', '每周窗口', '每月窗口']);
  assert.doesNotMatch(`${settingsGlm?.text ?? ''}\n${settingsGo?.text ?? ''}`, /额度窗口/);
  assert.match(drill.text, /4,739/);
  assert.match(drill.text, /可重置速率限制 2 次/);
  assert.equal(settings.dots, 0);
  assert.ok(settings.cards.some(card => card.id === 'cursor' && card.text.includes('Ultra')));
  assert.match(provider.text, /Pro/);
  assert.match(provider.text, /4,739/);
  assert.equal(pageErrors.length, 0, JSON.stringify(pageErrors));
  assert.equal(consoleErrors.length, 0, JSON.stringify(consoleErrors));

  await writeFile(path.join(outputDir, 'report.json'), JSON.stringify({
    window: closed,
    pageErrors,
    consoleErrors,
    overview,
    drill: { text: drill.text, cards: drill.cards },
    settings: { dots: settings.dots, cards: settings.cards.map(card => ({ id: card.id, tone: card.tone, brand: card.brand })) },
    provider: { text: provider.text },
  }, null, 2));
});
