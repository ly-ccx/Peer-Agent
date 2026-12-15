import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installBotLayout() {
  localStorage.setItem('peer.projectAgent.botListWidth', new URLSearchParams(location.search).get('view'));
  const settings = { appearance: { mode: new URLSearchParams(location.search).get('theme') || 'dark', windowMaterial: 'solid' }, projectAgent: { shell: 'bots' } };
  const model = { id: 'm', label: 'GPT-5.4', available: true, groupId: 'openai', model: 'gpt-5.4', providerName: 'OpenAI' };
  const provider = { ...model, enabled: true, name: 'OpenAI', apiKeyConfigured: true, authMethod: 'api_key' };
  const profile = {
    workspaceId: 'dev', displayName: 'peer-dev', kind: 'project', agentConversationId: 'thread',
    avatar: { kind: 'generated', shape: 'star', color: 'teal', variant: 0, neck: 'none' },
    modelPolicy: { overrides: { project_agent: { mode: 'fixed', modelProviderId: model.id } } },
  };
  const item = { workspaceId: 'dev', profile, state: { running: 0, needsYou: 0, unread: 0 }, activeSessions: [], preview: 'Ready', lastActiveAt: new Date().toISOString() };
  const subscribe = () => () => {};
  const unavailable = async () => ({ ok: false, items: [], conversations: [], workspaces: [] });
  const reclick = location.search.includes('reclick');
  const createdAt = new Date().toISOString();
  const active = [58, 59].map(number => ({
    number, matterId: String(number), title: number === 58 ? '修复后重跑 #57' : '复核交付结果',
    status: 'in_progress', needsYou: false, revision: 1, briefRevision: 1, lastEffectiveChangeAt: createdAt,
    doneMeans: [{ id: 'c1', text: '核对任务执行结果', status: 'open' }], runCount: 0,
    origin: { kind: 'bot_chat' }, latestSeq: 0, deliveryHistory: [],
  }));
  window.peerAgent = new Proxy({
    initialSettings: settings,
    updaterGetStatus: async () => ({ currentVersion: '0.1.0-rc.55', status: 'idle' }),
    getBootstrap: async () => ({
      availableLocales: ['zh-CN'], capabilities: [], projects: [], llmProviders: [provider],
      session: { sessionId: 'fixture', status: 'local_ready', accessLevel: 'full_access', locale: 'zh-CN' },
    }),
    getSettings: async () => settings,
    getShortcutStatus: async () => null,
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({ ok: true, items: [item] }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: false, pinned: false, revision: 'fixture' }),
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [], snapshots: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, groups: [], teams: [], revision: 1 }),
    projectAgentGet: async () => ({
      ok: true, profile, path: '/fixture/peer-dev', pathExists: true, modelOptions: [model],
      modelViews: { project_agent: { eligibleModelIds: ['m'], resolution: { ok: true, selection: { modelProviderId: 'm' } } } },
    }),
    projectAgentGitOverview: async () => ({ ok: true, mode: 'single', repos: [{ repoKey: '.', name: 'peer-dev', defaultRef: 'origin/main' }], defaultBases: {} }),
    projectAgentReadAccessPolicy: async () => ({ ok: true, policy: { workspaceId: 'dev', conversationId: 'thread', revision: 1, accessLevel: 'full_local' } }),
    projectAgentReadInputDraft: async () => ({ ok: true, snapshot: { revision: 0, draft: { text: '', attachments: [] }, pending: [] } }),
    projectAgentListObligationGrants: async () => ({ ok: true, grants: [] }),
    projectAgentListSessions: async () => ({ ok: true, sessions: [] }),
    projectAgentListApprovals: async () => ({ ok: true, directCards: [], approvals: [] }),
    projectMatter: async ({ method, matterId }) => !reclick ? unavailable() : method === 'list'
      ? { ok: true, active, activeCount: 2, delivered: [], cancelled: [], needsYou: [] }
      : { ok: true, matter: active.find(m => m.matterId === matterId), runs: [], activities: [], events: [] },
    projectAgentReadConversation: async () => ({
      ok: true, messages: reclick ? [{ id: 'r', role: 'assistant', kind: 'agent_reply', createdAt,
        content: '已重新派发 [修复后重跑 #57](matter:58)，完成后将 [复核交付结果](matter:59)。', meta: { modelLabel: 'Peer' } }] : [], nextCursor: null, cards: [], pendingInputs: [],
      threadRuntime: { runtimeState: 'locked', lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin' }, conversationId: 'thread' },
    }),
    llmListProviders: async () => [provider],
    botBus: { list: unavailable, onChange: subscribe },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      return String(key).startsWith('on') ? subscribe : unavailable;
    },
  });
  if (location.search.includes('post-decision')) {
    const tail = 'handoff-active';
    profile.activeConversationId = tail;
    const at = n => new Date(Date.now() - (10 - n) * 60000).toISOString();
    const gate = { workspaceId: 'dev', matterId: '58', gateId: 'g', status: 'answered', version: 2,
      questions: [{ questionId: 'q', prompt: '复验哪个版本？', options: [{ id: 'app', label: '只修了运行中的 Peer，按各任务原候选复验' }] }],
      answers: [{ questionId: 'q', optionId: 'app' }], updatedAt: at(4), createdAt: at(2) };
    const task = { ...active[0], title: '修复后重跑 #57：批量复核未通过核对的任务', lastGate: gate, latestRunHostStatus: 'verification_failed' };
    const session = { sessionId: 'session', title: task.title, matterId: '58', status: 'result_ready', followUpEpoch: 1,
      resultRevision: at(8), followUp: { owner: 'bot', reason: 'verification_failed', inCurrentList: true } };
    item.activeSessions = [session];
    const messages = [
      { id: 'u', role: 'user', kind: 'user_input', createdAt: at(0), content: '我修复了以上的问题，所以请你再派一次' },
      { id: 'reply', role: 'assistant', kind: 'agent_reply', sources: ['session'], createdAt: at(1), content: '已重新派发 [修复后重跑 #57](matter:58)。我会按各项任务的交付证据复核。' },
      { id: 'gate', role: 'assistant', kind: 'system_card', card: 'decision_gate', createdAt: at(2),
        cards: [{ cardId: 'gate', kind: 'decision_gate', actions: [{ id: 'open_matter', payload: gate }] }] },
      { id: 'notice', role: 'assistant', kind: 'system_card', card: 'matter_verification', createdAt: at(9),
        cards: [{ cardId: 'notice', kind: 'matter_verification', matterId: '58', number: 58, title: task.title, noCodeChanges: true,
          sessionId: 'session', followUpEpoch: 1, resultRevision: at(8), briefRevision: 1, replyMessageId: 'reply-final',
          summary: '按原候选复核后发现，#49 和 #51 的交付报告都是相同的 404 错误。建议优先追查报告写入环节，再补验 #49 的死锁修复。' }] },
    ];
    const items = ['已按原候选继续复验', '已检查七项交付报告'].map((statusText, n) => ({
      id: 'step' + n, sortKey: { occurredAtMs: Date.parse(at(5 + n)), sourceRank: 30, sourceSeq: n, stableId: 'step' + n },
      payload: { kind: 'worker_status', statusText, executor: { id: 'peer', displayName: 'Peer' }, targetTitle: task.title },
      inspectTarget: { kind: 'matter', matterId: '58' },
    }));
    window.reads = [];
    Object.assign(window.peerAgent, {
      projectAgentListSessions: async () => ({ ok: true, sessions: [session] }),
      projectMatter: async ({ method }) => method === 'list' ? { ok: true, active: [task], delivered: [], cancelled: [], needsYou: [] }
        : { ok: true, matter: task, runs: [], events: [], activities: [{
          kind: 'matter_thread_message', actorKind: 'main_bot', activityId: 'final', seq: 21, createdAt: at(9),
          body: '按各任务原候选复验的完整收尾回复', payload: { conversationId: '58', messageId: 'reply-final' },
        }] },
      projectAgentReadConversation: async p => {
        window.reads.push(p);
        return { ok: true, messages, nextCursor: null, cards: [], pendingInputs: [],
          threadRuntime: { runtimeState: 'locked', lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin' }, conversationId: tail },
          ...(p.includeQuietFeed && p.conversationId === tail ? { quietFeedStatus: 'full', quietFeed: { items, activeWaits: [], feedVersion: 'active' } } : {}) };
      },
    });
  }
}

function composerGeometry() {
  const rect = selector => document.querySelector(selector).getBoundingClientRect();
  const controls = ['.bot-attach-button', '.bot-access-picker button', 'button.bot-branch-trigger',
    '.unified-runtime-trigger', '.bot-composer-actions button[type=submit]'];
  const overlaps = [];
  for (const [i, name] of controls.entries()) {
    const a = rect(name);
    for (const other of controls.slice(i + 1)) {
      const b = rect(other);
      if (a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top) overlaps.push([name, other]);
    }
  }
  return {
    sidebar: rect('.bot-column').width, stage: rect('.bot-main-thread').width,
    label: rect('.unified-runtime-trigger .model-selection-trigger-label').width, overlaps,
    overflow: document.documentElement.scrollWidth - innerWidth,
  };
}

test('BotListShell preserves the reading stage, composer controls and drawer focus at narrow widths', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { app, page, open } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1040, height: 720, focusable: false, useContentSize: true });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const resize = async width => {
    await app.evaluate(({ BrowserWindow }, w) => BrowserWindow.getAllWindows()[0].setContentSize(w, 720), width);
    await page.waitForFunction(w => innerWidth === w, width);
  };
  const check = async () => {
    const geometry = await page.evaluate(composerGeometry);
    assert.deepEqual(geometry.overlaps, []);
    assert.ok(geometry.label >= 38);
    assert.equal(geometry.overflow, 0);
    return geometry;
  };
  for (const [width, sidebar] of [[1040, 240], [960, 240], [1040, 360], [960, 360]]) {
    await resize(width);
    await open(String(sidebar), 'dark');
    await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
    await page.locator('.unified-runtime-trigger .model-selection-trigger-label').waitFor();
    await page.locator('button.bot-branch-trigger').waitFor();
    await page.locator('.bot-access-picker button').waitFor();
    const before = await check();
    assert.equal(before.sidebar, sidebar);
    const identity = page.locator('.bot-main-identity').first();
    const panel = page.locator('[data-drawer-cover="true"] .bot-drawer-panel');
    for (const dismissal of ['Escape', 'outside']) {
      await identity.click();
      await panel.waitFor();
      await page.waitForFunction(() => document.activeElement.closest('.bot-drawer-panel'));
      assert.equal(await page.locator('[role="dialog"], [aria-modal="true"]').count(), 0);
      assert.equal((await check()).stage, before.stage);
      assert.ok(await panel.evaluate(node => node.getBoundingClientRect().bottom
        <= document.querySelector('.bot-composer').getBoundingClientRect().top));
      if (dismissal === 'Escape') await page.keyboard.press('Escape');
      else await page.mouse.click(sidebar === 240 ? 100 : sidebar + 50, 200);
      await panel.waitFor({ state: 'detached' });
      await page.waitForFunction(() => document.activeElement.matches('.bot-main-identity'));
    }
  }
  const chrome = await page.evaluate(() => innerWidth - document.querySelector('.bot-main-thread').getBoundingClientRect().width);
  for (const stage of [360, 380, 400, 420, 440]) {
    await resize(Math.round(stage + chrome));
    assert.equal((await check()).stage, stage);
  }
  await resize(1280);
  await page.locator('.bot-main-identity').first().evaluate(b => b.click());
  await page.locator('.bot-drawer-dock.is-open').waitFor();
  assert.ok((await check()).stage >= 460);
  assert.deepEqual(errors, []);
});

test('entity links reclaim the work panel after reply details and navigation', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';
  const { app, page, open, capture } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1280, height: 840, focusable: false, useContentSize: true });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const click = selector => page.locator(selector).first().click();
  const link = id => click('.markdown-entity-link[data-entity-id="' + id + '"]');
  const back = '.matter-ledger-bar nav button';
  const history = '.bot-util-nav button:nth-child(2)';
  const forward = '.bot-util-nav button:nth-child(3)';
  const controls = '.resource-workspace-controls button';
  const heading = '.resource-detail-heading';
  const verify = async id => {
    await page.locator('.matter-ledger-bar nav').filter({ hasText: '#' + id }).waitFor();
    await page.waitForFunction(() => !document.querySelector('.bot-work-panel').getAnimations().length);
    const metrics = await page.evaluate(() => {
      const chat = document.querySelector('.bot-work-primary');
      const work = document.querySelector('.bot-work-panel');
      const rect = el => {
        const { x, y, width, height } = el.getBoundingClientRect();
        return { x, y, width, height };
      };
      // Composite translucent message and header fills before measuring text.
      const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
      const paint = color => {
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 1, 1);
        const linear = Array.from(ctx.getImageData(0, 0, 1, 1).data, n => n / 255)
          .map(c => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
        return linear[0] * .2126 + linear[1] * .7152 + linear[2] * .0722;
      };
      const contrast = node => {
        const layers = [];
        for (let el = node; el; el = el.parentElement) layers.unshift(getComputedStyle(el).backgroundColor);
        let bg = paint('white');
        for (const layer of layers) bg = paint(layer);
        const fg = paint(getComputedStyle(node).color);
        return (Math.max(fg, bg) + .05) / (Math.min(fg, bg) + .05);
      };
      return {
        theme: document.documentElement.dataset.theme, width: innerWidth,
        chatRect: rect(chat), workPanelRect: rect(work),
        details: document.querySelectorAll('.resource-detail-heading, .bot-reply-details-slot').length,
        scrims: document.querySelectorAll('.bot-work-panel-scrim').length,
        overflow: Math.max(...[document.documentElement, chat, work, work.querySelector('.matter-detail-layer')]
          .map(el => el.scrollWidth - el.clientWidth)),
        contrast: Math.min(...[...document.querySelectorAll('.markdown-entity-link,.matter-ledger-bar nav button,.matter-ledger-bar nav span:last-child')].map(contrast)),
      };
    });
    console.log(JSON.stringify(metrics));
    assert.equal(metrics.details, 0);
    assert.equal(metrics.scrims, 0);
    assert.ok(metrics.chatRect.width > 0 && metrics.workPanelRect.width > 0);
    assert.ok(metrics.chatRect.x + metrics.chatRect.width <= metrics.workPanelRect.x);
    assert.equal(metrics.overflow, 0);
    assert.ok(metrics.contrast >= 4.5);
    await page.locator('.verification-receipt button').evaluate(b => b.click());
    await page.locator('[data-matter-reply="reply-final"]').waitFor({ timeout: 5000 });
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.matterReply), 'reply-final');
  };
  for (const theme of ['dark', 'light']) {
    for (const width of [1280, 960]) {
      await app.evaluate(({ BrowserWindow }, w) => BrowserWindow.getAllWindows()[0].setContentSize(w, 840), width);
      await open('reclick', theme);
      await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
      await page.waitForFunction(theme => document.documentElement.dataset.theme === theme, theme);
      await link(58);
      await click(back);
      await link(58);
      await verify(58);
      await click('.matter-ledger-tools [aria-label="关闭面板"]');
      await page.locator('.bot-work-panel[aria-hidden="true"]').waitFor({ state: 'hidden' });
      await click('.bot-message-action-details');
      await page.locator('.bot-reply-details[data-reply-id="r"]').waitFor();
      await click(controls + ':first-child');
      await page.locator(controls + '[aria-pressed="true"]').waitFor();
      await click(controls + ':last-child');
      await page.locator(heading).waitFor({ state: 'detached' });
      await link(58);
      for (const id of [58, 59, 58]) {
        await click(back);
        await page.locator('.bot-work-panel[data-matter-phase="overview"][aria-hidden="false"]').waitFor();
        await link(id);
        await verify(id);
      }
      await capture('item-517-reclick-fix-' + theme + (width === 960 ? '-narrow' : '') + '.png');
      await click(history);
      await page.locator(back).waitFor({ state: 'detached' });
      await click(forward);
      await verify(58);
      await click(history);
      await link(58);
      await verify(58);
      await click(history);
      await link(59);
      await verify(59);
      await click('.matter-ledger-tools [aria-label="关闭面板"]');
      await link(58);
      await verify(58);
      await click('.bot-message-action-details');
      await page.locator('.bot-reply-details[data-reply-id="r"]').waitFor();
      await link(59);
      await verify(59);
    }
  }
  assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(w => w.isVisible())), false);
  assert.deepEqual(errors, []);
});

test('post-decision handoff shows progress, failed chip and one linked conclusion', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';
  const { app, page, open, capture } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1200, height: 840, focusable: false, useContentSize: true });
  page.on('pageerror', error => console.error(error.message));
  for (const theme of ['dark', 'light']) {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await open('post-decision', theme);
    await page.locator('.brand-startup-loader').waitFor({ state: 'detached' });
    await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
    await page.locator('.verification-receipt').waitFor();
    assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(w => w.isVisible() || w.isFocused())), false);
    await page.waitForFunction(() => {
      const el = document.querySelector('.verification-receipt');
      const rect = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(rect.left + 10, rect.top + 10)) && !document.getAnimations().some(a => a.effect?.getTiming().iterations !== Infinity && a.playState === 'running');
    });
    await capture('item-523-post-decision-' + theme + '.png');
    assert.ok(await page.evaluate(() => window.reads.some(p => p.includeQuietFeed && p.conversationId === 'handoff-active')));
    const thread = await page.locator('.bot-thread').first().innerText();
    assert.match(thread, /已拍板[\s\S]*已检查七项交付报告[\s\S]*查看收尾回复[\s\S]*404/);
    assert.equal(await page.locator('.verification-receipt').count(), 1);
    assert.equal(await page.locator('.bot-inline-worker-status').first().innerText(), '核对未通过');
    const metrics = await page.locator('.verification-receipt').evaluate(el => {
      const rgb = color => color.match(/[\d.]+/g).map(Number);
      const lum = color => rgb(color).slice(0, 3).map(v => v / 255).map(c => c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4)
        .reduce((s, n, i) => s + n * [.2126, .7152, .0722][i], 0);
      let bg = el;
      while (bg.parentElement && getComputedStyle(bg).backgroundColor === 'rgba(0, 0, 0, 0)') bg = bg.parentElement;
      const a = lum(getComputedStyle(el).color), b = lum(getComputedStyle(bg).backgroundColor);
      return { contrast: (Math.max(a,b)+.05)/(Math.min(a,b)+.05), background: getComputedStyle(bg).backgroundColor,
        overflow: Math.max(...[el, ...el.querySelectorAll('*'), document.querySelector('.quiet-header')].map(node => node.scrollWidth - node.clientWidth)) };
    });
    console.log(theme, metrics);
    assert.equal(metrics.overflow, 0);
    assert.ok(metrics.contrast >= 4.5);
    await page.locator('.verification-receipt button').evaluate(b => b.click());
    await page.locator('[data-matter-reply="reply-final"]').waitFor({ timeout: 5000 });
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.matterReply), 'reply-final');
  }
});
