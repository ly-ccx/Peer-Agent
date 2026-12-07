import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const outputDir = process.env.PEER_ITEM240_SHOTS
  ?? path.join(os.tmpdir(), 'peer-screenshots-item240');

function installUnifiedFixture() {
  const params = new URLSearchParams(location.search);
  const locale = params.get('lang') || 'zh-CN';
  const observedAt = new Date().toISOString();
  const reset = minutes => String(Math.floor(Date.now() / 1000 + minutes * 60));
  const settings = { appearance: { mode: params.get('theme'), windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const provider = (name, id, authMethod) => ({
    id, groupId: id, provider: id, channelId: id, name, model: id, enabled: true, apiKeyConfigured: true,
    accountUsageRevision: `renderer-${id}`, authMethod,
  });
  const providers = [
    provider('Codex', 'codex', 'oauth_chatgpt'),
    provider('GLM Coding Plan (国区)', 'glm-coding-plan-cn', 'api_key'),
    provider('OpenCode Go', 'opencode-go', 'api_key'),
    provider('API 余额服务商', 'api-balance', 'api_key'),
  ];
  const l1 = {
    source: 'peer', status: 'observed', freshness: 'current', observedAt,
    coverage: { files: 1, scannedBytes: 0, damagedLines: 0, gaps: 0, partial: false },
    page: { rows: [], totals: {}, nextOffset: null },
  };
  const unavailable = { status: 'unavailable', freshness: 'unavailable' };
  const bucket = (tokens, sessions, cost) => ({
    inputTokens: tokens * 0.2, totalTokens: tokens, outputTokens: tokens * 0.15, cacheReadTokens: tokens * 0.65, cacheWriteTokens: 0,
    sessions, observations: sessions, estimatedCostUsd: cost, missingPrices: 0,
  });
  const days = Array.from({ length: 30 }, (_, index) => {
    const peer = 20 + index;
    const codex = 10 + (index % 7);
    const bySource = {
      peer: { ...bucket(peer * 1000, 1, peer * 0.02), apiActualByCurrency: { CNY: 12.5, USD: peer * 0.02 } },
      codex: { ...bucket(codex * 1000, 1, null), estimatedCostUsd: null, subscriptionEquivalentByCurrency: { USD: codex * 0.04 } },
    };
    return {
      date: new Date(Date.UTC(2026, 10, 1 + index)).toISOString().slice(0, 10),
      totalTokens: peer + codex, estimatedCostUsd: peer * 0.02, missingPrices: 0, sessions: 2, observations: 2,
      apiActualByCurrency: { CNY: 12.5, USD: peer * 0.02 },
      subscriptionEquivalentByCurrency: { USD: codex * 0.04 },
      bySource,
    };
  });
  const quotas = groupId => {
    const window = (name, remainingPercent, minutes) => ({ window: { window: name, remainingPercent, resetsAt: reset(minutes) } });
    if (groupId === 'codex') return [window('5h', 0, 134), window('weekly', 38, 68 * 60)];
    if (groupId === 'glm-coding-plan-cn') return [
      window('GLM Coding Plan (国区) · 5h 窗口', 85, 210),
      window('GLM Coding Plan (国区) · MCP / 扩展池', 87, 210),
    ];
    if (groupId === 'opencode-go') return [
      { id: '5h', remainingPercent: 100, reset: reset(180) },
      { id: 'weekly', remainingPercent: 100, reset: reset(48 * 60) },
      { id: 'monthly', remainingPercent: 100, reset: reset(20 * 24 * 60) },
    ];
    return [];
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
      currentVersion: '0.1.0-rc.54', availableVersion: null, channel: 'beta', preference: 'auto', enabled: false, phase: 'idle',
    }),
    llmListProviders: async () => providers.map(item => ({ ...item })),
    usageGetSnapshot: async query => {
      const group = query.filters?.groupId;
      const windows = quotas(group);
      const l4 = group === 'api-balance'
        ? { status: 'observed', vendor: { status: 'observed', balances: [{ currency: 'CNY', total: '764.46' }] } }
        : group ? { ...unavailable, vendor: { ...unavailable, missingReason: 'endpoint_not_supported' } } : unavailable;
      return {
        schemaVersion: 1, catalogVersion: '2026-12-07', observedAt, account: null,
        l1, l2: (query.localLogs ?? []).map(source => ({ source, observation: { ...l1, source } })),
        l3: windows.length ? { status: 'observed', source: 'official_subscription', observedAt, windows } : unavailable,
        l4, interruptions: [],
        ...(query.includeDaily ? { daily: days } : {}),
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
  localStorage.setItem('peer.usage.local-logs', JSON.stringify(['codex']));
}

function measureQuota(scope) {
  const root = document.querySelector(scope);
  const grid = root?.querySelector('.quota-channel-grid, .usage-quota-grid');
  const cards = [...(root?.querySelectorAll('.quota-channel-card') ?? [])].map(card => ({
    name: card.querySelector('.quota-channel-name')?.textContent?.trim() ?? '',
    metric: card.querySelector('.quota-channel-metric strong')?.textContent?.trim() ?? '',
    labels: [...card.querySelectorAll('.quota-channel-sub-name')].map(item => item.textContent.trim()),
  }));
  const segment = root?.querySelector('.usage-quota-metric button[aria-pressed="true"], .usage-segment button[aria-pressed="true"]');
  const focus = segment ? getComputedStyle(segment) : null;
  const canvas = document.createElement('canvas').getContext('2d');
  let chroma = null;
  if (focus?.outlineColor) {
    canvas.fillStyle = focus.outlineColor;
    canvas.fillRect(0, 0, 1, 1);
    const rgb = [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3);
    chroma = Math.max(...rgb) - Math.min(...rgb);
  }
  const texts = cards.flatMap(card => [card.name, ...card.labels]);
  return {
    cards: cards.length,
    names: cards.map(card => card.name),
    metrics: cards.map(card => card.metric),
    labels: cards.map(card => card.labels),
    scrollOverflow: grid ? grid.scrollHeight - grid.clientHeight : null,
    scrollHint: root?.querySelectorAll('.usage-quota-scroll-hint').length ?? 0,
    truncated: texts.filter(text => text.includes('gl...') || text.endsWith('...')),
    repeatedPrefix: texts.filter(text => text.includes('GLM Coding Plan (国区) ·')),
    segmentBorderTop: focus?.borderTopWidth ?? null,
    focusOutline: focus?.outlineStyle ?? null,
    focusChroma: chroma,
  };
}

test('capture hidden Item 240 quota screenshots', { timeout: 180_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.CI = 'false';
  await mkdir(outputDir, { recursive: true });
  const { page, open } = await openCraftFixture(
    t, "import './renderer/src/main.tsx';", installUnifiedFixture, { width: 1280, height: 900 },
  );
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.setViewportSize({ width: 1280, height: 900 });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
  const evidence = [];
  const click = locator => locator.evaluate(button => button.click());
  async function ready(theme) {
    await open('unified-240', theme);
    await page.locator('.bot-usage-button').or(page.locator('.peer-recovery-details')).waitFor();
    const recovery = page.locator('.peer-recovery-details pre');
    if (await recovery.count()) throw new Error(await recovery.textContent());
    await page.locator('.brand-startup-loader').waitFor({ state: 'detached' });
    await page.locator(`html[data-theme="${theme}"]`).waitFor();
  }
  async function shot(name, scope, expectedNames) {
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', fromSurface: true });
    const png = Buffer.from(data, 'base64');
    const file = path.join(outputDir, name);
    await writeFile(file, png);
    const measured = await page.evaluate(measureQuota, scope);
    evidence.push({ name, sha256: createHash('sha256').update(png).digest('hex'), bytes: png.length, ...measured });
    assert.deepEqual(measured.names, expectedNames, JSON.stringify(measured));
    assert.ok(measured.scrollOverflow <= 1, JSON.stringify(measured));
    assert.equal(measured.scrollHint, 0);
    assert.deepEqual(measured.truncated, []);
    assert.deepEqual(measured.repeatedPrefix, []);
    if (measured.segmentBorderTop) assert.equal(measured.segmentBorderTop, '0px');
    if (measured.focusOutline === 'solid') assert.equal(measured.focusChroma, 0);
    return measured;
  }
  async function showModal() {
    await click(page.locator('.bot-usage-button'));
    await page.locator('.usage-quota-modal').waitFor();
    await page.locator('.quota-channel-card').nth(3).waitFor();
  }

  const overview = ['Codex', 'GLM Coding Plan (国区)', 'OpenCode Go', 'API 余额服务商'];
  await ready('dark');
  await showModal();
  await shot('01-quota-modal-unified-obsidian.png', '.usage-quota-modal', overview);
  await click(page.locator('.quota-channel-card').filter({ hasText: 'Codex' }));
  await page.getByRole('button', { name: '返回总览' }).waitFor();
  await shot('03-quota-modal-drilldown-obsidian.png', '.usage-quota-modal', ['Codex']);

  await ready('light');
  await showModal();
  await shot('02-quota-modal-unified-paper.png', '.usage-quota-modal', overview);

  for (const [theme, name] of [['dark', '04-usage-settings-unified-obsidian.png'], ['light', '05-usage-settings-unified-paper.png']]) {
    await ready(theme);
    await showModal();
    await click(page.getByRole('button', { name: '完整统计与预算' }));
    await page.locator('.usage-quota-modal').waitFor({ state: 'detached' });
    await click(page.getByRole('button', { name: '数据源', exact: true }));
    await click(page.getByRole('button', { name: '立即刷新' }));
    await page.locator('.usage-settings .quota-channel-card').nth(3).waitFor();
    await click(page.getByRole('button', { name: '数据源', exact: true }));
    await page.locator('.usage-sources-popover').waitFor({ state: 'detached' });
    await page.locator('[data-usage-channels]').evaluate(section => section.scrollIntoView({ block: 'start' }));
    const settings = await shot(name, '.usage-settings', overview);
    assert.equal(settings.segmentBorderTop, '0px');
  }

  const body = ['# Item #240 渠道统一计量截图', '', '隐藏无焦点 Electron（show: false）采集。量化断言在采集时已执行。', ''];
  for (const item of evidence) {
    body.push(`## ${item.name}`, '', `- SHA-256: \`${item.sha256}\``, `- 渠道卡数量: ${item.cards}`, `- 渠道: ${item.names.join('、')}`, `- 主指标: ${item.metrics.join('、')}`, `- 网格溢出 scrollHeight-clientHeight: ${item.scrollOverflow}`, `- 小 v 滚动按钮: ${item.scrollHint}`, `- 截断标签: ${item.truncated.length ? item.truncated.join(', ') : '无'}`, `- 重复渠道前缀: ${item.repeatedPrefix.length ? item.repeatedPrefix.join(', ') : '无'}`, `- 分段激活 borderTopWidth: ${item.segmentBorderTop ?? '未测量'}`, `- 焦点色度: ${item.focusChroma ?? '未测量'}（0 为非蓝色）`, '');
  }
  await writeFile(path.join(outputDir, 'evidence.md'), body.join('\n'));
});
