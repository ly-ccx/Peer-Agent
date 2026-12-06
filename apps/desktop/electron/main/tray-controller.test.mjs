import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { setImmediate } from 'node:timers/promises';

import {
  TRAY_MENU_INPUT_CACHE_TTL_MS,
  TRAY_RECENT_EXPANDED_LIMIT,
  TRAY_RECENT_LIMIT,
  TRAY_SUBSCRIPTION_REFRESH_DELAY_MS,
  applyTrayBadge,
  buildTrayMenuFingerprint,
  buildTrayMenuTemplate,
  createTrayController,
  trayBadgeTitle,
  truncateTrayTitle,
  workspaceShortName,
} from './tray-controller.mjs';

function liveTrayHarness(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const state = { count: 1, reads: 0, shell: 'bots', fail: false, titles: [] };
  class Tray {
    setToolTip() {}
    setIgnoreDoubleClickEvents() {}
    setContextMenu() {}
    setTitle(value) { state.titles.push(value); }
    on() {}
    destroy() {}
  }
  const controller = createTrayController({ Tray, Menu: { buildFromTemplate: rows => rows },
    nativeImage: { createFromBuffer: () => ({ isEmpty: () => false, setTemplateImage() {} }) },
    workspaceRoot: fileURLToPath(new URL('../../../../', import.meta.url)), isPackaged: false,
    isProjectAgentEnabled: () => true, shellMode: () => state.shell,
    getNeedsYouCount: () => { state.reads++; if (state.fail) throw Error('unavailable'); return state.count; },
    listRecentConversations: async () => [],
  });
  assert.equal(controller.isActive(), true);
  t.after(() => controller.destroy());
  return { controller, state };
}

describe('tray badge subscription', () => {
  it('coalesces event storms without a synchronous roster read or starvation', async t => {
    const { controller, state } = liveTrayHarness(t);
    await controller.refresh({ force: true }); state.reads = 0; state.titles = [];
    const start = performance.now();
    for (let i = 0; i < 200; i++) controller.refreshBadge();
    const elapsed = performance.now() - start;
    t.diagnostic('200 badge invalidations: ' + elapsed.toFixed(3) + ' ms');
    assert.ok(elapsed < 5);
    assert.equal(state.reads, 0, 'broadcast must not synchronously scan Bot facts');
    t.mock.timers.tick(60); state.count = 3;
    for (let i = 0; i < 200; i++) controller.refreshBadge();
    t.mock.timers.tick(39); assert.equal(state.reads, 0);
    t.mock.timers.tick(1); await setImmediate(); assert.equal(state.reads, 1);
    assert.deepEqual(state.titles, ['3'], 'bounded callback reads latest count');
    state.count = 4; controller.refreshBadge(); t.mock.timers.tick(100); await setImmediate();
    assert.equal(state.reads, 2); assert.deepEqual(state.titles, ['3', '4']);
  });

  it('explicit refresh is immediate and cancels its duplicate; destroy removes queued work', async t => {
    const { controller, state } = liveTrayHarness(t);
    await controller.refresh({ force: true }); state.reads = 0;
    controller.refreshBadge(); state.count = 7;
    await controller.refresh({ force: true });
    assert.equal(state.reads, 1); assert.equal(state.titles.at(-1), '7');
    t.mock.timers.tick(100); assert.equal(state.reads, 1);
    controller.refreshBadge(); controller.destroy();
    t.mock.timers.tick(1000); controller.refreshBadge();
    await controller.refresh({ force: true }); t.mock.timers.tick(1000);
    assert.equal(state.reads, 1, 'disposed tray may not read project facts');
  });

  it('uses current shell and retains the last valid count after a failed read', async t => {
    const { controller, state } = liveTrayHarness(t);
    await controller.refresh({ force: true }); state.reads = 0;
    controller.refreshBadge(); state.shell = 'classic'; t.mock.timers.tick(100); await setImmediate();
    assert.equal(state.reads, 0); assert.equal(state.titles.at(-1), '');
    state.shell = 'bots'; controller.refreshBadge(); t.mock.timers.tick(100); await setImmediate();
    assert.equal(state.titles.at(-1), '1');
    controller.refreshBadge(); state.fail = true; t.mock.timers.tick(100); await setImmediate();
    assert.equal(state.reads, 2); assert.equal(state.titles.at(-1), '1');
  });
});

describe('trayBadgeTitle', () => {
  it('stays empty while the project agent switch is off', () => {
    const tray = { titles: [], setTitle(value) { this.titles.push(value); } };
    assert.equal(trayBadgeTitle(0), '');
    assert.equal(trayBadgeTitle(4), '4');
    assert.equal(trayBadgeTitle(120), '99+');
    assert.equal(applyTrayBadge(tray, { enabled: false, count: 4, previous: '' }), '');
    assert.deepEqual(tray.titles, []);
    assert.equal(applyTrayBadge(tray, { enabled: true, count: 4, previous: '' }), '4');
    assert.equal(applyTrayBadge(tray, { enabled: true, count: 120, previous: '4' }), '99+');
    assert.equal(applyTrayBadge(tray, { enabled: false, count: 4, previous: '99+' }), '');
    assert.deepEqual(tray.titles, ['4', '99+', '']);
  });
});

describe('truncateTrayTitle', () => {
  it('falls back to 新任务 for empty titles', () => {
    assert.equal(truncateTrayTitle(''), '新任务');
    assert.equal(truncateTrayTitle('   '), '新任务');
    assert.equal(truncateTrayTitle(null), '新任务');
  });

  it('truncates long titles with ellipsis', () => {
    const long = '这是一个非常非常非常非常非常非常非常非常非常非常长的会话标题用来测试截断';
    const out = truncateTrayTitle(long, 10);
    assert.ok(out.endsWith('…'));
    assert.ok(out.length <= 10);
  });
});

describe('workspaceShortName', () => {
  it('returns basename for absolute paths', () => {
    assert.equal(workspaceShortName('/Users/me/Documents/DEV/github/peer_agent'), 'peer_agent');
    assert.equal(workspaceShortName(''), '');
  });
});

describe('buildTrayMenuTemplate', () => {
  it('shows recent Automation results and returns to the exact Run', () => {
    let target = null;
    const template = buildTrayMenuTemplate({
      automationRuntime: { activeCount: 1, globallyPaused: false },
      recentAutomationRuns: [{
        automationId: 'a1', runId: 'r1', automationName: 'Daily review',
        status: 'succeeded', summary: 'Two repositories changed.',
      }],
      handlers: { onOpenAutomationRun: (value) => { target = value; } },
    });
    const item = template.find((entry) => entry.id === 'tray-automation-run-r1');
    assert.equal(item.label, 'Daily review');
    assert.match(item.sublabel, /Two repositories changed/);
    item.click();
    assert.deepEqual(target, { automationId: 'a1', runId: 'r1' });
  });
  it('builds empty Recent state with lifecycle actions', () => {
    const calls = [];
    const template = buildTrayMenuTemplate({
      recent: [],
      handlers: {
        onNewChat: () => calls.push('new'),
        onOpenApp: () => calls.push('open'),
        onQuit: () => calls.push('quit'),
      },
    });

    const labels = template.map((item) => item.label).filter(Boolean);
    assert.ok(labels.includes('最近任务'));
    assert.ok(labels.includes('暂无任务'));
    // 无溢出时不展示「更多」
    assert.equal(labels.includes('更多'), false);
    assert.ok(labels.includes('新任务'));
    assert.ok(labels.includes('打开 Peer Agent'));
    assert.ok(labels.includes('退出 Peer Agent'));

    template.find((item) => item.id === 'tray-new-chat').click();
    template.find((item) => item.id === 'tray-open').click();
    template.find((item) => item.id === 'tray-quit').click();
    assert.deepEqual(calls, ['new', 'open', 'quit']);
  });

  it('shows automation runtime status and pause control', () => {
    const calls = [];
    const template = buildTrayMenuTemplate({
      automationRuntime: { activeCount: 3, globallyPaused: false },
      handlers: {
        onToggleAutomations: (paused) => calls.push(paused),
        onOpenAutomations: () => calls.push('open'),
      },
    });
    assert.ok(template.some((item) => item.label === 'Automations · 3 active'));
    template.find((item) => item.id === 'tray-automations-toggle').click();
    template.find((item) => item.id === 'tray-automations-open').click();
    assert.deepEqual(calls, [true, 'open']);
  });

  it('includes recent conversations with title and workspace subtitle', () => {
    const opened = [];
    const recent = [
      { id: 'c1', title: '排查任务崩溃', workspacePath: '/ws/peer_agent' },
      { id: 'c2', title: '为什么上下文差这么多', workspacePath: '/ws/peer-knowledge' },
    ];
    const template = buildTrayMenuTemplate({
      recent,
      handlers: {
        onOpenConversation: (payload) => opened.push(payload),
      },
    });

    const recentItems = template.filter((item) => String(item.id || '').startsWith('tray-recent:'));
    assert.equal(recentItems.length, 2);
    assert.equal(recentItems[0].label, '排查任务崩溃');
    assert.equal(recentItems[0].sublabel, 'peer_agent');
    assert.equal(recentItems[1].label, '为什么上下文差这么多');
    assert.equal(recentItems[1].sublabel, 'peer-knowledge');
    recentItems[0].click();
    assert.deepEqual(opened[0], {
      conversationId: 'c1',
      workspacePath: '/ws/peer_agent',
      source: 'tray-recent',
    });
  });

  it('omits sublabel when conversation has no workspace path', () => {
    const template = buildTrayMenuTemplate({
      recent: [{ id: 'c-empty-ws', title: '无工作区会话', workspacePath: '' }],
    });
    const recentItems = template.filter((item) => String(item.id || '').startsWith('tray-recent:'));
    assert.equal(recentItems.length, 1);
    assert.equal(recentItems[0].label, '无工作区会话');
    assert.equal(recentItems[0].sublabel, undefined);
  });

  it('keeps primary recent items to TRAY_RECENT_LIMIT and puts overflow in more submenu', () => {
    const opened = [];
    const recent = Array.from({ length: TRAY_RECENT_LIMIT + 3 }, (_, i) => ({
      id: `c${i}`,
      title: `会话 ${i}`,
      workspacePath: `/ws/${i}`,
    }));
    const template = buildTrayMenuTemplate({
      recent,
      handlers: {
        onOpenConversation: (payload) => opened.push(payload.conversationId),
      },
    });
    const primary = template.filter((item) => String(item.id || '').startsWith('tray-recent:'));
    assert.equal(primary.length, TRAY_RECENT_LIMIT);
    const more = template.find((item) => item.id === 'tray-more');
    assert.ok(more, 'should show 更多 submenu when overflow exists');
    assert.ok(Array.isArray(more.submenu));
    assert.equal(more.submenu.length, 3);
    assert.equal(more.submenu[0].id, `tray-recent:c${TRAY_RECENT_LIMIT}`);
    more.submenu[0].click();
    assert.deepEqual(opened, [`c${TRAY_RECENT_LIMIT}`]);
  });

  it('caps submenu overflow by TRAY_RECENT_EXPANDED_LIMIT', () => {
    const recent = Array.from({ length: TRAY_RECENT_EXPANDED_LIMIT + 5 }, (_, i) => ({
      id: `c${i + 1}`,
      title: `会话 ${i + 1}`,
      workspacePath: '/tmp/ws',
    }));
    const template = buildTrayMenuTemplate({ recent });
    const primary = template.filter((item) => String(item.id || '').startsWith('tray-recent:'));
    const more = template.find((item) => item.id === 'tray-more');
    assert.equal(primary.length, TRAY_RECENT_LIMIT);
    assert.ok(more?.submenu);
    assert.equal(more.submenu.length, TRAY_RECENT_EXPANDED_LIMIT - TRAY_RECENT_LIMIT);
  });

  it('hides more submenu when total recent fits collapsed limit', () => {
    const recent = Array.from({ length: 3 }, (_, i) => ({
      id: `c${i + 1}`,
      title: `会话 ${i + 1}`,
    }));
    const template = buildTrayMenuTemplate({ recent });
    assert.equal(template.some((item) => item.id === 'tray-more'), false);
  });
});


describe('bot shell tray', () => {
  it('lists bots that need you and keeps the classic recent menu otherwise', () => {
    let opened = null;
    const bots = buildTrayMenuTemplate({
      mode: 'bots',
      needsYou: [
        { workspaceId: 'quiet', profile: { displayName: '安静' }, state: { needsYou: 0 } },
        { workspaceId: 'ws-1', profile: { displayName: '发布' }, state: { needsYou: 2 } },
      ],
      recent: [{ id: 'classic', title: '旧会话' }],
      handlers: { onOpenBot: (payload) => { opened = payload; } },
    });
    assert.equal(bots.some((item) => item.label === '需要你'), true);
    assert.equal(bots.some((item) => item.label === '旧会话'), false);
    assert.equal(bots.some((item) => item.label === '安静'), false);
    const row = bots.find((item) => item.id === 'tray-recent:ws-1');
    assert.equal(row.label, '发布');
    assert.equal(row.sublabel, '2');
    row.click();
    assert.deepEqual(opened, { workspaceId: 'ws-1' });

    const classic = buildTrayMenuTemplate({
      recent: [{ id: 'classic', title: '旧会话', workspacePath: '/repo' }],
    });
    assert.equal(classic.some((item) => item.label === '最近任务'), true);
    assert.equal(classic.some((item) => item.label === '旧会话'), true);
    assert.equal(classic.some((item) => item.label === '需要你'), false);
  });
});

describe('buildTrayMenuFingerprint', () => {
  it('is stable for equivalent menu inputs and changes when content changes', () => {
    const base = {
      recent: [{ id: 'c1', title: 'A', updatedAt: 't1', workspacePath: '/x', status: 'active' }],
      recentAutomationRuns: [{ automationId: 'a1', runId: 'r1', automationName: 'Auto', status: 'running', summary: 's', updatedAt: 't2' }],
      automationRuntime: { activeCount: 1, globallyPaused: false },
    };
    const first = buildTrayMenuFingerprint(base);
    const second = buildTrayMenuFingerprint({
      recent: [{ ...base.recent[0] }],
      recentAutomationRuns: [{ ...base.recentAutomationRuns[0] }],
      automationRuntime: { ...base.automationRuntime },
    });
    assert.equal(first, second);
    const changed = buildTrayMenuFingerprint({
      ...base,
      recent: [{ ...base.recent[0], title: 'B' }],
    });
    assert.notEqual(first, changed);
  });

  it('uses a longer subscription refresh delay than the previous 2s storm window', () => {
    assert.ok(TRAY_SUBSCRIPTION_REFRESH_DELAY_MS >= 5_000);
    assert.ok(TRAY_MENU_INPUT_CACHE_TTL_MS >= 5_000);
  });
});
