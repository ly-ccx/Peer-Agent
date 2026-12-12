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
  buildTrayContextMenuTemplate,
  buildTrayMenuFingerprint,
  buildTrayMenuTemplate,
  createTrayController,
  createTrayIconAnimator,
  trayBadgeTitle,
  truncateTrayTitle,
} from './tray-controller.mjs';
import { createTrayPopoverController, TRAY_POPOVER_IDLE_DESTROY_MS } from './tray-popover-window.mjs';
import { projectTrayActivity, resolveTrayPopoverBounds } from './tray-popover-model.mjs';

function liveTrayHarness(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const state = { count: 1, reads: 0, enabled: true, fail: false, titles: [] };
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
    isProjectAgentEnabled: () => state.enabled,
    getNeedsYouCount: () => { state.reads++; if (state.fail) throw Error('unavailable'); return state.count; },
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

  it('uses current badge enablement and retains the last valid count after a failed read', async t => {
    const { controller, state } = liveTrayHarness(t);
    await controller.refresh({ force: true }); state.reads = 0;
    controller.refreshBadge(); state.enabled = false; t.mock.timers.tick(100); await setImmediate();
    assert.equal(state.reads, 0); assert.equal(state.titles.at(-1), '');
    state.enabled = true; controller.refreshBadge(); t.mock.timers.tick(100); await setImmediate();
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
  it('builds empty Needs You state with lifecycle actions', () => {
    const calls = [];
    const template = buildTrayMenuTemplate({
      handlers: {
        onNewChat: () => calls.push('new'),
        onOpenApp: () => calls.push('open'),
        onQuit: () => calls.push('quit'),
      },
    });

    const labels = template.map((item) => item.label).filter(Boolean);
    assert.ok(labels.includes('需要你'));
    assert.ok(labels.includes('没有需要你的机器人'));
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
    assert.ok(template.some((item) => item.label === '自动化 · 3 项运行中'));
    assert.equal(template.find((item) => item.id === 'tray-automations-toggle').label, '暂停全部自动化');
    template.find((item) => item.id === 'tray-automations-toggle').click();
    template.find((item) => item.id === 'tray-automations-open').click();
    assert.deepEqual(calls, [true, 'open']);
  });

  it('hides the pause control when no automation is running', () => {
    const template = buildTrayMenuTemplate({
      automationRuntime: { activeCount: 0, globallyPaused: true },
    });
    assert.ok(template.some((item) => item.label === '自动化 · 0 项运行中'));
    assert.equal(template.some((item) => item.id === 'tray-automations-toggle'), false);
    assert.equal(template.find((item) => item.id === 'tray-automations-open').label, '打开自动化');
  });

  it('keeps primary recent items to TRAY_RECENT_LIMIT and puts overflow in more submenu', () => {
    const opened = [];
    const needsYou = Array.from({ length: TRAY_RECENT_LIMIT + 3 }, (_, i) => ({
      workspaceId: `c${i}`,
      profile: { displayName: `Bot ${i}` }, state: { needsYou: 1 },
    }));
    const template = buildTrayMenuTemplate({
      needsYou,
      handlers: {
        onOpenBot: (payload) => opened.push(payload.workspaceId),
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
    const needsYou = Array.from({ length: TRAY_RECENT_EXPANDED_LIMIT + 5 }, (_, i) => ({
      workspaceId: `c${i + 1}`,
      profile: { displayName: `Bot ${i + 1}` }, state: { needsYou: 1 },
    }));
    const template = buildTrayMenuTemplate({ needsYou });
    const primary = template.filter((item) => String(item.id || '').startsWith('tray-recent:'));
    const more = template.find((item) => item.id === 'tray-more');
    assert.equal(primary.length, TRAY_RECENT_LIMIT);
    assert.ok(more?.submenu);
    assert.equal(more.submenu.length, TRAY_RECENT_EXPANDED_LIMIT - TRAY_RECENT_LIMIT);
  });

  it('hides more submenu when total recent fits collapsed limit', () => {
    const needsYou = Array.from({ length: 3 }, (_, i) => ({
      workspaceId: `c${i + 1}`,
      profile: { displayName: `Bot ${i + 1}` }, state: { needsYou: 1 },
    }));
    const template = buildTrayMenuTemplate({ needsYou });
    assert.equal(template.some((item) => item.id === 'tray-more'), false);
  });
});


describe('bot shell tray', () => {
  it('lists bots that need you', () => {
    let opened = null;
    const bots = buildTrayMenuTemplate({
      needsYou: [
        { workspaceId: 'quiet', profile: { displayName: '安静' }, state: { needsYou: 0 } },
        { workspaceId: 'ws-1', profile: { displayName: '发布' }, state: { needsYou: 2 } },
      ],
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

  });
});

describe('buildTrayMenuFingerprint', () => {
  it('is stable for equivalent menu inputs and changes when content changes', () => {
    const base = {
      needsYou: [{ workspaceId: 'b1', profile: { displayName: 'A' }, state: { needsYou: 1 } }],
      recentAutomationRuns: [{ automationId: 'a1', runId: 'r1', automationName: 'Auto', status: 'running', summary: 's', updatedAt: 't2' }],
      automationRuntime: { activeCount: 1, globallyPaused: false },
    };
    const first = buildTrayMenuFingerprint(base);
    const second = buildTrayMenuFingerprint({
      needsYou: [{ ...base.needsYou[0] }],
      recentAutomationRuns: [{ ...base.recentAutomationRuns[0] }],
      automationRuntime: { ...base.automationRuntime },
    });
    assert.equal(first, second);
    const changed = buildTrayMenuFingerprint({
      ...base,
      needsYou: [{ ...base.needsYou[0], profile: { displayName: 'B' } }],
    });
    assert.notEqual(first, changed);
  });

  it('uses a longer subscription refresh delay than the previous 2s storm window', () => {
    assert.ok(TRAY_SUBSCRIPTION_REFRESH_DELAY_MS >= 5_000);
    assert.ok(TRAY_MENU_INPUT_CACHE_TTL_MS >= 5_000);
  });
});

describe('tray icon animator', () => {
  it('keeps needs-you ahead of working and drops the timer when idle, asleep, or reduced motion', () => {
    const images = {
      idle: { id: 'idle' },
      needsYou: { id: 'needs' },
      working: [{ id: '0' }, { id: '1' }, { id: '2' }, { id: '3' }],
    };
    const shown = [];
    let timers = 0;
    const animator = createTrayIconAnimator({
      setImage: (image) => shown.push(image.id),
      images,
      scheduleInterval: () => {
        timers += 1;
        return { unref() {} };
      },
      clear: () => { timers -= 1; },
    });
    assert.equal(animator.apply({ needsYouCount: 2, workingCount: 4 }).mode, 'needsYou');
    assert.equal(timers, 0);
    assert.equal(shown.at(-1), 'needs');
    assert.equal(animator.apply({ workingCount: 2 }).timerActive, true);
    assert.equal(timers, 1);
    assert.equal(animator.apply({ workingCount: 2, screenAsleep: true }).timerActive, false);
    assert.equal(timers, 0);
    assert.equal(animator.apply({ workingCount: 2 }).timerActive, true);
    assert.equal(animator.apply({ workingCount: 2, reducedMotion: true }).timerActive, false);
    assert.equal(animator.apply({}).mode, 'idle');
    assert.equal(timers, 0);
    assert.equal(shown.at(-1), 'idle');
  });
});

describe('tray popover host', () => {
  it('projects waiting and working bots and clamps the panel under the menu bar', () => {
    const activity = projectTrayActivity([
      { workspaceId: 'archived', profile: { displayName: '旧', status: 'archived' }, state: { needsYou: 4, running: 1 } },
      { workspaceId: 'b', profile: { displayName: '乙' }, state: { needsYou: 2 }, preview: '待确认' },
      { workspaceId: 'c', profile: { displayName: '丙' }, state: { agentStatus: 'thinking' }, activeSessions: [{ title: '写测试', status: 'running' }] },
    ]);
    assert.equal(activity.needsYouCount, 2);
    assert.equal(activity.workingCount, 1);
    assert.equal(activity.needsYou[0].summary, '待确认');
    assert.equal(activity.working[0].summary, '写测试');
    const bounds = resolveTrayPopoverBounds({
      trayBounds: { x: 1400, y: 0, width: 20, height: 24 },
      workArea: { x: 0, y: 0, width: 1440, height: 900 },
      width: 316,
      height: 200,
    });
    assert.equal(bounds.width, 316);
    assert.equal(bounds.x, 1440 - 316);
    assert.equal(bounds.y, 30);
  });

  it('creates the popover on the first click, shows it only after layout, and destroys it after an idle minute', () => {
    let constructed = 0;
    let shows = 0;
    let destroyed = 0;
    const timers = [];
    let clock = 1_000;
    class BrowserWindow {
      constructor(options) {
        constructed += 1;
        this.options = options;
        this.visible = false;
        this.handlers = {};
      }
      on(event, fn) { this.handlers[event] = fn; }
      loadURL() {}
      setAlwaysOnTop() {}
      setBounds(bounds) { this.bounds = bounds; }
      getBounds() { return { width: 316, height: 120, ...(this.bounds ?? {}) }; }
      isDestroyed() { return this.destroyed === true; }
      isVisible() { return this.visible === true; }
      show() { shows += 1; this.visible = true; }
      hide() { this.visible = false; }
      focus() {}
      destroy() { destroyed += 1; this.destroyed = true; }
      webContents = { send() {} };
    }
    const popover = createTrayPopoverController({
      BrowserWindow,
      screen: { getDisplayMatching: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }) },
      preloadPath: '/preload.cjs',
      rendererLocation: 'http://127.0.0.1:5173/index.html',
      getSnapshot: async () => ({ locale: 'zh-CN', needsYou: [], working: [], needsYouCount: 0, workingCount: 0, automation: { activeCount: 0, globallyPaused: false } }),
      mayShow: true,
      platform: 'darwin',
      now: () => clock,
      schedule: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
      clearSchedule: (id) => { timers[id - 1] = null; },
    });
    assert.equal(constructed, 0);
    assert.equal(popover.isCreated(), false);
    const anchor = { x: 200, y: 0, width: 20, height: 24 };
    assert.equal(popover.toggle(anchor), true);
    assert.equal(constructed, 1);
    assert.equal(shows, 0);
    popover.layout({ height: 900 });
    assert.equal(shows, 1);
    assert.equal(popover.isOpen(), true);
    popover.toggle(anchor);
    assert.equal(popover.isOpen(), false);
    clock = 1_100;
    assert.equal(popover.toggle(anchor), false);
    clock = 2_000;
    assert.equal(popover.toggle(anchor), true);
    popover.layout({ height: 220 });
    const window = popover.show(anchor);
    window.handlers.blur();
    assert.equal(popover.isOpen(), false);
    const pending = timers.filter(Boolean);
    assert.equal(pending.at(-1).ms, TRAY_POPOVER_IDLE_DESTROY_MS);
    pending.at(-1).fn();
    assert.equal(destroyed, 1);
    assert.equal(popover.isCreated(), false);
    assert.equal(popover.wasCreated(), true);
  });

  it('stays hidden and tears the window down when the desktop test must not show a window', () => {
    let shows = 0;
    const timers = [];
    class BrowserWindow {
      constructor() { this.visible = false; }
      on() {}
      loadURL() {}
      setAlwaysOnTop() {}
      setBounds() {}
      getBounds() { return { height: 120 }; }
      isDestroyed() { return this.destroyed === true; }
      isVisible() { return this.visible; }
      show() { shows += 1; this.visible = true; }
      hide() {}
      focus() {}
      destroy() { this.destroyed = true; }
      webContents = { send() {} };
    }
    const popover = createTrayPopoverController({
      BrowserWindow,
      preloadPath: '/preload.cjs',
      rendererLocation: 'http://127.0.0.1:5173/',
      mayShow: false,
      now: () => 0,
      schedule: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
      clearSchedule: () => {},
    });
    popover.toggle({ x: 0, y: 0, width: 20, height: 22 });
    popover.layout({ height: 180 });
    assert.equal(shows, 0);
    assert.equal(timers[0].ms, TRAY_POPOVER_IDLE_DESTROY_MS);
    timers[0].fn();
    assert.equal(popover.isCreated(), false);
  });
});

describe('tray click opens the popover and a Chinese context menu', () => {
  it('does not install the long menu, and the right click stays in Chinese', async () => {
    const events = {};
    let popup = null;
    let toggled = null;
    let hidden = 0;
    let contextMenus = 0;
    class Tray {
      setToolTip() {}
      setIgnoreDoubleClickEvents() {}
      setImage() {}
      setTitle() {}
      setContextMenu() { contextMenus += 1; }
      popUpContextMenu(menu) { popup = menu; }
      getBounds() { return { x: 4, y: 0, width: 20, height: 22 }; }
      on(event, fn) { events[event] = fn; }
      destroy() {}
    }
    const controller = createTrayController({
      Tray,
      Menu: { buildFromTemplate: (rows) => rows },
      nativeImage: { createFromBuffer: () => ({ isEmpty: () => false, setTemplateImage() {} }) },
      workspaceRoot: fileURLToPath(new URL('../../../../', import.meta.url)),
      isPackaged: false,
      isProjectAgentEnabled: () => true,
      getNeedsYouCount: async () => 0,
      getWorkingCount: async () => 0,
      popover: {
        toggle: (bounds) => { toggled = bounds; },
        hide: () => { hidden += 1; },
        publish: async () => {},
        destroy: () => {},
      },
    });
    events.click(null, { x: 12, y: 0, width: 20, height: 22 });
    assert.deepEqual(toggled, { x: 12, y: 0, width: 20, height: 22 });
    events['right-click']();
    assert.equal(hidden, 1);
    assert.equal(contextMenus, 0);
    assert.deepEqual(popup.map((item) => item.label).filter(Boolean), ['打开 Peer Agent', '设置', '退出 Peer Agent']);
    const labels = buildTrayContextMenuTemplate().map((item) => item.label).filter(Boolean);
    assert.deepEqual(labels, ['打开 Peer Agent', '设置', '退出 Peer Agent']);
    controller.destroy();
  });

  it('stops the working animation on sleep and resumes it on wake', async () => {
    const listeners = new Map();
    let timers = 0;
    const powerMonitor = {
      on(event, fn) {
        const list = listeners.get(event) ?? [];
        list.push(fn);
        listeners.set(event, list);
      },
      removeListener(event, fn) {
        listeners.set(event, (listeners.get(event) ?? []).filter((item) => item !== fn));
      },
    };
    const controller = createTrayController({
      Tray: class {
        setToolTip() {}
        setIgnoreDoubleClickEvents() {}
        setImage() {}
        setContextMenu() {}
        on() {}
        destroy() {}
      },
      Menu: { buildFromTemplate: (rows) => rows },
      nativeImage: { createFromBuffer: () => ({ isEmpty: () => false, setTemplateImage() {} }) },
      workspaceRoot: fileURLToPath(new URL('../../../../', import.meta.url)),
      isPackaged: false,
      isProjectAgentEnabled: () => true,
      getNeedsYouCount: async () => 0,
      getWorkingCount: async () => 2,
      scheduleInterval: () => { timers += 1; return { unref() {} }; },
      clearScheduledInterval: () => { timers -= 1; },
      powerMonitor,
    });
    await controller.refresh({ force: true });
    assert.equal(timers, 1);
    listeners.get('lock-screen')[0]();
    assert.equal(timers, 0);
    listeners.get('unlock-screen')[0]();
    assert.equal(timers, 1);
    listeners.get('suspend')[0]();
    assert.equal(timers, 0);
    controller.destroy();
    assert.equal(timers, 0);
  });
});
