import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';

import { pickExistingTrayIconPath, pickTrayIconSlot, resolveTrayIconPaths } from './tray-icon-paths.mjs';
import { trayMenuLabels } from './tray-copy.mjs';
import { createTrayPopoverController } from './tray-popover-window.mjs';
import { buildTrayPopoverSnapshot, countWorkingBots } from './tray-popover-model.mjs';
import { sendWhenReady } from './main-window-recovery.mjs';

export const TRAY_RECENT_LIMIT = 5;
/** 托盘「更多」二级菜单最多展示到第 N 条（含一级已展示的前 TRAY_RECENT_LIMIT 条）。 */
export const TRAY_RECENT_EXPANDED_LIMIT = 20;
export const TRAY_TITLE_MAX_CHARS = 36;
/**
 * 订阅驱动的托盘菜单重建延迟。
 * CLI/跨进程变更风暴时，2s 仍可能叠到同步 git/list；抬到 5s，点击路径仍即时 refresh。
 */
export const TRAY_SUBSCRIPTION_REFRESH_DELAY_MS = 5_000;
/**
 * 订阅刷新复用最近一次托盘输入的窗口。
 * 指纹未变时跳过 listConversations/listRuns 等同步加载。
 */
export const TRAY_MENU_INPUT_CACHE_TTL_MS = 5_000;
/** Bound presentation-only badge work without postponing it during event storms. */
export const TRAY_BADGE_REFRESH_DELAY_MS = 100;
/** Working-cat frame time. Idle, needs-you, reduced motion, and sleep clear this timer. */
export const TRAY_WORKING_FRAME_MS = 450;

export function resolveTrayIconMode({
  needsYouCount = 0,
  workingCount = 0,
  reducedMotion = false,
  screenAsleep = false,
} = {}) {
  if (Number(needsYouCount) > 0) return 'needsYou';
  if (Number(workingCount) > 0 && !reducedMotion && !screenAsleep) return 'working';
  if (Number(workingCount) > 0) return 'working-paused';
  return 'idle';
}

export function createTrayIconAnimator({
  setImage,
  images,
  frameMs = TRAY_WORKING_FRAME_MS,
  scheduleInterval = setInterval,
  clear = clearInterval,
} = {}) {
  let timer = null;
  let frame = 0;
  let shown = '';

  function stop() {
    if (timer === null) return;
    clear(timer);
    timer = null;
  }

  function paint(key, image) {
    if (!image || shown === key) return;
    shown = key;
    setImage?.(image);
  }

  function apply(state = {}) {
    const mode = resolveTrayIconMode(state);
    if (mode !== 'working') stop();
    if (mode === 'needsYou') paint('needsYou', images?.needsYou || images?.idle);
    else if (mode === 'working' || mode === 'working-paused') {
      const frames = Array.isArray(images?.working) ? images.working : [];
      const current = frames[mode === 'working' ? frame % Math.max(frames.length, 1) : 0] || images?.idle;
      if (mode === 'working-paused') paint('working-paused', current);
      else if (timer === null) {
        frame = 0;
        paint('working-0', frames[0] || images?.idle);
        if (frames.length > 1) {
          timer = scheduleInterval(() => {
            frame = (frame + 1) % frames.length;
            shown = '';
            paint(`working-${frame}`, frames[frame] || images?.idle);
          }, frameMs);
          timer?.unref?.();
        }
      }
    } else paint('idle', images?.idle);
    return { mode, timerActive: timer !== null };
  }

  return {
    apply,
    stop,
    isRunning: () => timer !== null,
  };
}

/** 菜单栏角标。开关关闭或没有「需要你」时为空，调用方据此保持 beta.1 不写 title。 */
export function trayBadgeTitle(count) {
  const value = Number(count);
  if (!Number.isFinite(value) || value <= 0) return '';
  const rounded = Math.trunc(value);
  return rounded > 99 ? '99+' : String(rounded);
}

/**
 * 只在角标变化时写 Tray title。开关关闭且从未写过时不调用 setTitle。
 * @returns {string} 这次应显示的角标
 */
export function applyTrayBadge(tray, { enabled = false, count = 0, previous = '' } = {}) {
  const next = enabled === true ? trayBadgeTitle(count) : '';
  if (next === previous) return next;
  if (typeof tray?.setTitle === 'function') tray.setTitle(next);
  return next;
}

export function truncateTrayTitle(title, maxChars = TRAY_TITLE_MAX_CHARS) {
  const text = String(title ?? '').replace(/\s+/g, ' ').trim();
  if (!text) return '新任务';
  if (text.length <= maxChars) return text;
  return `${text.slice(0, Math.max(1, maxChars - 1))}…`;
}

/** 托盘菜单内容指纹：未变时跳过 Menu.buildFromTemplate / setContextMenu。 */
export function buildTrayMenuFingerprint({
  recentAutomationRuns = [],
  automationRuntime = null,
  needsYou = [],
} = {}) {
  return JSON.stringify({
    needsYou: (Array.isArray(needsYou) ? needsYou : []).map((item) => ({
      id: item?.workspaceId ?? item?.id ?? null,
      needsYou: item?.state?.needsYou ?? null,
      title: item?.profile?.displayName ?? item?.title ?? null,
    })),
    recentAutomationRuns: (Array.isArray(recentAutomationRuns) ? recentAutomationRuns : []).map((item) => ({
      automationId: item?.automationId ?? null,
      runId: item?.runId ?? null,
      automationName: item?.automationName ?? null,
      status: item?.status ?? null,
      summary: item?.summary ?? null,
      updatedAt: item?.updatedAt ?? null,
    })),
    automationRuntime: automationRuntime
      ? {
          activeCount: automationRuntime.activeCount ?? 0,
          globallyPaused: Boolean(automationRuntime.globallyPaused),
        }
      : null,
  });
}

/**
 * Pure menu template builder (testable without Electron).
 * Labels intentionally bilingual-capable; default Chinese product copy for MVP.
 */
export function buildTrayContextMenuTemplate({ locale, labels, handlers = {} } = {}) {
  const copy = { ...trayMenuLabels(locale), ...labels };
  return [
    { label: copy.open, id: 'tray-open', click: () => handlers.onOpenApp?.() },
    { label: copy.settings, id: 'tray-settings', click: () => handlers.onOpenSettings?.() },
    { type: 'separator' },
    { label: copy.quit, id: 'tray-quit', click: () => handlers.onQuit?.() },
  ];
}

export function buildTrayMenuTemplate({
  locale,
  labels = {},
  handlers = {},
  collapsedLimit = TRAY_RECENT_LIMIT,
  expandedLimit = TRAY_RECENT_EXPANDED_LIMIT,
  automationRuntime = null,
  recentAutomationRuns = [],
  needsYou = [],
} = {}) {
  const copy = { ...trayMenuLabels(locale), ...labels };
  const L = {
    recent: copy.needsYou,
    empty: copy.needsYouEmpty,
    more: copy.more,
    newChat: copy.newChat,
    open: copy.open,
    quit: copy.quit,
  };

  const items = [];
  items.push({ label: L.recent, enabled: false });

  const all = (Array.isArray(needsYou) ? needsYou : [])
    .filter(bot => typeof bot?.workspaceId === 'string' && bot.workspaceId && Number(bot.state?.needsYou) > 0);
  const primaryLimit = Math.max(1, Number(collapsedLimit) || TRAY_RECENT_LIMIT);
  const totalLimit = Math.max(primaryLimit, Number(expandedLimit) || TRAY_RECENT_EXPANDED_LIMIT);
  const capped = all.slice(0, totalLimit);
  const primary = capped.slice(0, primaryLimit);
  const overflow = capped.slice(primaryLimit);

  const toBotItem = bot => ({
    label: truncateTrayTitle(bot.profile?.displayName || bot.workspaceId),
    sublabel: String(Number(bot.state.needsYou)),
    id: `tray-recent:${bot.workspaceId}`,
    click: () => handlers.onOpenBot?.({ workspaceId: bot.workspaceId }),
  });

  if (primary.length === 0) {
    items.push({ label: L.empty, enabled: false });
  } else {
    for (const bot of primary) {
      items.push(toBotItem(bot));
    }
  }

  // 溢出机器人放进「更多」二级菜单，避免一级菜单被拉长。
  if (overflow.length > 0) {
    items.push({ type: 'separator' });
    items.push({
      label: L.more,
      id: 'tray-more',
      submenu: overflow.map(toBotItem),
    });
  }

  items.push({ type: 'separator' });
  if (automationRuntime) {
    const activeCount = Number(automationRuntime.activeCount) || 0;
    items.push({ label: copy.automations(activeCount), enabled: false });
    const recentRuns = Array.isArray(recentAutomationRuns) ? recentAutomationRuns.slice(0, 3) : [];
    for (const run of recentRuns) {
      const summary = truncateTrayTitle(run.summary || run.status || '结果');
      items.push({
        label: truncateTrayTitle(run.automationName || '自动化'),
        sublabel: `${run.status || 'completed'} · ${summary}`,
        id: `tray-automation-run-${run.runId}`,
        click: () => handlers.onOpenAutomationRun?.({ automationId: run.automationId, runId: run.runId }),
      });
    }
    if (activeCount > 0) {
      items.push({
        label: automationRuntime.globallyPaused ? copy.resume : copy.pause,
        id: 'tray-automations-toggle',
        click: () => handlers.onToggleAutomations?.(!automationRuntime.globallyPaused),
      });
    }
    items.push({ label: copy.openAutomations, id: 'tray-automations-open', click: () => handlers.onOpenAutomations?.() });
    items.push({ type: 'separator' });
  }
  items.push({
    label: L.newChat,
    id: 'tray-new-chat',
    click: () => handlers.onNewChat?.(),
  });
  items.push({
    label: L.open,
    id: 'tray-open',
    click: () => handlers.onOpenApp?.(),
  });
  items.push({ type: 'separator' });
  items.push({
    label: L.quit,
    id: 'tray-quit',
    click: () => handlers.onQuit?.(),
  });

  return items;
}

function loadTrayImage(nativeImage, iconPath) {
  if (!iconPath || !existsSync(iconPath)) return null;
  try {
    const base = path.basename(iconPath);
    const is2xName = /@2x\./i.test(base);
    let image = null;

    // For @2x / 32px templates, load via buffer + scaleFactor so macOS treats
    // them as 16pt Retina bitmaps. Never downscale 32→16 (that causes chunky edges).
    if (is2xName && typeof nativeImage?.createFromBuffer === 'function') {
      try {
        const buffer = readFileSync(iconPath);
        image = nativeImage.createFromBuffer(buffer, { scaleFactor: 2.0 });
      } catch {
        image = null;
      }
    }
    if (!image || image.isEmpty?.()) {
      image = nativeImage.createFromPath(iconPath);
    }
    if (!image || image.isEmpty?.()) return null;

    if (typeof image.getSize === 'function') {
      const size = image.getSize();
      const w = Number(size?.width) || 0;
      const h = Number(size?.height) || 0;
      // Menu-bar templates are 20×18 logical px. Only crush an oversized non-template fallback.
      const menuBarTemplate = w <= 22 && h <= 20;
      const legacy32 = w >= 30 && w <= 34 && h >= 30 && h <= 34;
      if (!is2xName && !menuBarTemplate && (w > 18 || h > 18) && !legacy32) {
        image = image.resize({ width: 16, height: 16 });
      }
    }

    // macOS Template naming + setTemplateImage enables auto invert on menu bar.
    if (typeof image.setTemplateImage === 'function') {
      image.setTemplateImage(true);
    }
    return image;
  } catch {
    return null;
  }
}

function loadTrayIconSet(nativeImage, paths) {
  const loadSlot = (slot) => loadTrayImage(nativeImage, pickTrayIconSlot(slot, { existsSync }));
  const idle = loadSlot(paths.idle) || loadTrayImage(nativeImage, pickExistingTrayIconPath(paths, { existsSync }));
  const working = (Array.isArray(paths.working) ? paths.working : []).map((slot) => loadSlot(slot) || idle);
  return {
    idle,
    working: working.length === 4 ? working : [idle, idle, idle, idle],
    needsYou: loadSlot(paths.needsYou) || idle,
  };
}

/**
 * Create macOS/Windows tray controller for recent conversations.
 *
 * deps:
 * - Tray, Menu, nativeImage (electron)
 * - resolvePaths / listRecentConversations / handlers
 */
export function createTrayController({
  Tray,
  Menu,
  nativeImage,
  app,
  isPackaged,
  workspaceRoot,
  resourcesRoot,
  listRecentAutomationRuns = null,
  getAutomationRuntime = null,
  handlers = {},
  platform = process.platform,
  isProjectAgentEnabled = () => false,
  getNeedsYouCount = () => 0,
  getWorkingCount = () => 0,
  listNeedsYouBots = async () => [],
  getLocale = () => 'zh-CN',
  popover = null,
  powerMonitor = null,
  systemPreferences = null,
  prefersReducedMotion = null,
  scheduleInterval = setInterval,
  clearScheduledInterval = clearInterval,
} = {}) {
  if (typeof Tray !== 'function' || typeof Menu?.buildFromTemplate !== 'function') {
    return {
      isActive: () => false,
      refresh: async () => {},
      refreshBadge: () => {},
      destroy: () => {},
    };
  }

  const paths = resolveTrayIconPaths({ isPackaged, workspaceRoot, resourcesRoot });
  const icons = loadTrayIconSet(nativeImage, paths);
  const image = icons.idle;
  if (!image) {
    console.warn('[tray] icon missing or empty, tray disabled:', paths.template);
    return {
      isActive: () => false,
      refresh: async () => {},
      refreshBadge: () => {},
      destroy: () => {},
    };
  }

  let tray = null;
  let destroyed = false;
  let refreshTimer = null;
  let badgeRefreshTimer = null;

  const boundHandlers = {
    onNewChat: () => handlers.onNewChat?.(),
    onOpenApp: () => handlers.onOpenApp?.(),
    onOpenAutomations: () => handlers.onOpenAutomations?.(),
    onOpenAutomationRun: (target) => handlers.onOpenAutomationRun?.(target),
    onToggleAutomations: (paused) => handlers.onToggleAutomations?.(paused),
    onQuit: () => handlers.onQuit?.(),
    onOpenBot: (payload) => handlers.onOpenBot?.(payload),
    onOpenSettings: () => handlers.onOpenSettings?.(),
  };

  let lastMenuFingerprint = null;
  let cachedMenuInputs = null;
  let cachedMenuInputsAt = 0;
  let badgeTitle = '';
  let workingCount = 0;
  let screenAsleep = false;
  let releasePower = () => {};

  let badgeRevision = 0;
  let badgeCount = 0;
  let badgeRead = null;
  let badgeReadingRevision = -1;

  const animator = createTrayIconAnimator({
    setImage: (next) => tray?.setImage?.(next),
    images: icons,
    scheduleInterval,
    clear: clearScheduledInterval,
  });

  function badgeEnabled() {
    try { return isProjectAgentEnabled() !== false; }
    catch { return false; }
  }

  function motionReduced() {
    try {
      if (typeof prefersReducedMotion === 'function') return prefersReducedMotion() === true;
      return systemPreferences?.getAnimationSettings?.().shouldRenderRichAnimation === false;
    } catch {
      return false;
    }
  }

  function applyIcon() {
    const enabled = badgeEnabled();
    animator.apply({
      needsYouCount: enabled ? badgeCount : 0,
      workingCount: enabled ? workingCount : 0,
      reducedMotion: motionReduced(),
      screenAsleep,
    });
  }

  function updateBadge() {
    if (destroyed || !tray) return;
    const enabled = badgeEnabled();
    badgeTitle = applyTrayBadge(tray, { enabled, count: badgeCount, previous: badgeTitle });
    if (!enabled) {
      applyIcon();
      return badgeRead;
    }
    if (badgeRead) return badgeRead;
    badgeReadingRevision = badgeRevision;
    badgeRead = Promise.resolve().then(getNeedsYouCount).then(async (count) => {
      if (destroyed || !tray) return;
      let working = workingCount;
      try { working = await getWorkingCount(); } catch (error) {
        console.warn('[tray] working count failed:', error);
      }
      if (destroyed || !tray) return;
      badgeCount = count;
      workingCount = Number(working) || 0;
      badgeTitle = applyTrayBadge(tray, { enabled: badgeEnabled(), count, previous: badgeTitle });
      applyIcon();
    }).catch(error => {
      console.warn('[tray] badge refresh failed:', error);
    }).finally(() => {
      badgeRead = null;
      if (badgeReadingRevision !== badgeRevision) scheduleBadgeRefresh();
    });
    return badgeRead;
  }

  async function loadTrayMenuInputs({ force = false } = {}) {
    const now = Date.now();
    if (
      !force
      && cachedMenuInputs
      && now - cachedMenuInputsAt < TRAY_MENU_INPUT_CACHE_TTL_MS
    ) {
      return cachedMenuInputs;
    }
    let needsYou;
    try {
      const listed = await listNeedsYouBots();
      needsYou = Array.isArray(listed) ? listed : [];
    } catch (err) {
      console.warn('[tray] listNeedsYouBots failed:', err);
      needsYou = cachedMenuInputs?.needsYou ?? [];
    }
    let recentAutomationRuns = [];
    try {
      const listed = await listRecentAutomationRuns?.({ limit: 3 });
      recentAutomationRuns = Array.isArray(listed) ? listed : [];
    } catch (err) {
      console.warn('[tray] listRecentAutomationRuns failed:', err);
    }
    const automationRuntime = typeof getAutomationRuntime === 'function'
      ? await getAutomationRuntime()
      : null;
    const inputs = { recentAutomationRuns, automationRuntime, needsYou };
    cachedMenuInputs = inputs;
    cachedMenuInputsAt = now;
    return inputs;
  }

  function scheduleBadgeRefresh() {
    if (destroyed || !tray || badgeRead || badgeRefreshTimer !== null) return;
    badgeRefreshTimer = setTimeout(() => {
      badgeRefreshTimer = null;
      void updateBadge();
    }, TRAY_BADGE_REFRESH_DELAY_MS);
    badgeRefreshTimer.unref?.();
  }

  function refreshBadge() {
    badgeRevision += 1;
    scheduleBadgeRefresh();
  }

  async function refresh({ force = false } = {}) {
    if (destroyed || !tray) return;
    if (badgeRefreshTimer !== null) {
      clearTimeout(badgeRefreshTimer);
      badgeRefreshTimer = null;
    }
    const badge = updateBadge();
    if (popover) {
      await badge;
      void popover.publish?.();
      return;
    }
    try {
      const inputs = await loadTrayMenuInputs({ force });
      const fingerprint = buildTrayMenuFingerprint(inputs);
      if (!force && fingerprint === lastMenuFingerprint) {
        await badge;
        return;
      }
      const template = buildTrayMenuTemplate({
        locale: getLocale(),
        recentAutomationRuns: inputs.recentAutomationRuns,
        handlers: boundHandlers,
        collapsedLimit: TRAY_RECENT_LIMIT,
        expandedLimit: TRAY_RECENT_EXPANDED_LIMIT,
        automationRuntime: inputs.automationRuntime,
        needsYou: inputs.needsYou,
      });
      const menu = Menu.buildFromTemplate(template);
      tray.setContextMenu(menu);
      lastMenuFingerprint = fingerprint;
    } catch (err) {
      console.warn('[tray] refresh failed:', err);
    }
    await badge;
  }

  // 性能治理：订阅驱动刷新抬到 5s 退避；TTL 内复用输入，跳过 listConversations/listRuns。
  // 点击/右键路径仍调用 refresh({ force: true }) 即时刷新。
  function scheduleRefresh(delayMs = TRAY_SUBSCRIPTION_REFRESH_DELAY_MS) {
    if (destroyed || popover) return;
    if (refreshTimer) return; // 已有排队刷新：不提前、不重置（风暴退避）
    refreshTimer = setTimeout(() => {
      refreshTimer = null;
      void refresh();
    }, delayMs);
  }

  tray = new Tray(image);
  tray.setToolTip(typeof app?.name === 'string' && app.name ? app.name : 'Peer Agent');
  if (platform === 'darwin' && typeof tray.setIgnoreDoubleClickEvents === 'function') {
    tray.setIgnoreDoubleClickEvents(true);
  }

  function bindPower() {
    if (!powerMonitor?.on) return;
    const sleep = () => { screenAsleep = true; applyIcon(); };
    const wake = () => { screenAsleep = false; applyIcon(); };
    const pairs = [
      ['suspend', sleep],
      ['lock-screen', sleep],
      ['resume', wake],
      ['unlock-screen', wake],
    ];
    for (const [event, listener] of pairs) powerMonitor.on(event, listener);
    const onMotion = () => applyIcon();
    try { systemPreferences?.on?.('accessibility-display-options-changed', onMotion); } catch { /* older Electron */ }
    releasePower = () => {
      for (const [event, listener] of pairs) powerMonitor.removeListener?.(event, listener);
      try { systemPreferences?.removeListener?.('accessibility-display-options-changed', onMotion); } catch { /* ignore */ }
    };
  }

  // Left click opens the lazy popover. Right click keeps a short native menu.
  // Without a popover, the full menu remains the context menu.
  if (popover) {
    tray.on?.('click', (_event, bounds) => {
      void updateBadge();
      popover.toggle?.(bounds || tray.getBounds?.());
    });
    tray.on?.('right-click', () => {
      popover.hide?.();
      try {
        const menu = Menu.buildFromTemplate(buildTrayContextMenuTemplate({
          locale: getLocale(),
          handlers: boundHandlers,
        }));
        tray.popUpContextMenu?.(menu);
      } catch {
        // ignore
      }
    });
    void updateBadge();
  } else {
    tray.on?.('click', () => {
      void refresh({ force: true }).then(() => {
        if (platform !== 'darwin' && tray && !destroyed) {
          try { tray.popUpContextMenu?.(); } catch { /* ignore */ }
        }
      });
    });
    tray.on?.('right-click', () => {
      void refresh({ force: true });
    });
    void refresh({ force: true });
  }
  bindPower();

  return {
    isActive: () => Boolean(tray) && !destroyed,
    refresh,
    refreshBadge,
    scheduleRefresh,
    destroy: () => {
      destroyed = true;
      animator.stop();
      releasePower();
      popover?.destroy?.();
      if (badgeRefreshTimer !== null) {
        clearTimeout(badgeRefreshTimer);
        badgeRefreshTimer = null;
      }
      if (refreshTimer) {
        clearTimeout(refreshTimer);
        refreshTimer = null;
      }
      if (tray) {
        try {
          tray.destroy();
        } catch {
          // ignore
        }
        tray = null;
      }
    },
  };
}

/** Class A desktop tray + popover composition backed by Core RPC snapshots. */
export function createDesktopTraySubsystem({
  app, BrowserWindow, Menu, nativeImage, powerMonitor, screen, systemPreferences, Tray,
  isPackaged, workspaceRoot, resourcesRoot, preloadPath, rendererLocation, trustedWindowRegistry,
  classicCoreBridge, getSettings, getProjectAgentDirectory, showOrCreateMainWindow, openNotificationRoute,
}) {
  const readAutomationRuntime = async () => {
    const [rt, active] = await Promise.all([
      classicCoreBridge.routineRuntimeState().catch(() => ({ globallyPaused: false })),
      classicCoreBridge.routineList({ statuses: ['active'] }).catch(() => []),
    ]);
    return { ...(rt || {}), activeCount: Array.isArray(active) ? active.length : 0 };
  };
  const listTrayBots = async () => {
    try { const rows = await getProjectAgentDirectory().listTrayBots?.(); return Array.isArray(rows) ? rows : []; }
    catch { return []; }
  };
  const popover = createTrayPopoverController({
    BrowserWindow, screen, preloadPath, rendererLocation,
    registerWindow: (record) => trustedWindowRegistry.registerWindow(record),
    getSnapshot: async () => buildTrayPopoverSnapshot({
      bots: await listTrayBots(),
      automationRuntime: await readAutomationRuntime(),
      locale: getSettings()?.locale || 'zh-CN',
    }),
    onAction: async (action) => {
      const sendNav = (kind) => sendWhenReady(showOrCreateMainWindow(), 'tray:navigate', { kind });
      if (action?.action === 'open-main') { showOrCreateMainWindow(); return { ok: true }; }
      if (action?.action === 'open-bot') { openNotificationRoute({ workspaceId: action.workspaceId, source: 'project-agent-notification' }); return { ok: Boolean(action.workspaceId) }; }
      if (action?.action === 'open-automations') { openNotificationRoute({ automationId: '' }); return { ok: true }; }
      if (action?.action === 'toggle-automations') { await classicCoreBridge.routineSetPaused({ paused: action.paused !== false }); return { ok: true }; }
      if (action?.action === 'ask-peer') {
        const globalBot = (await listTrayBots()).find((b) => b?.profile?.kind === 'global');
        if (globalBot?.workspaceId) openNotificationRoute({ workspaceId: globalBot.workspaceId, source: 'project-agent-notification' });
        else showOrCreateMainWindow();
        return { ok: true };
      }
      if (action?.action === 'quota' || action?.action === 'settings') { sendNav(action.action); return { ok: true }; }
      if (action?.action === 'quit') { app.quit(); return { ok: true }; }
      return { ok: false };
    },
  });
  const controller = createTrayController({
    popover, powerMonitor, systemPreferences, Tray, Menu, nativeImage, app, isPackaged, workspaceRoot, resourcesRoot,
    getLocale: () => getSettings()?.locale || 'zh-CN',
    getWorkingCount: async () => countWorkingBots(await listTrayBots()),
    listRecentAutomationRuns: async ({ limit = 3 } = {}) => {
      const runs = await classicCoreBridge.routineListRuns({ limit }).catch(() => []);
      return (Array.isArray(runs) ? runs : [])
        .filter((r) => r.receipt?.summary || r.failureReason || r.blockedReason)
        .map((r) => ({ automationId: r.automationId, runId: r.runId, automationName: r.snapshot?.name, status: r.status, summary: r.receipt?.summary || r.failureReason || r.blockedReason }));
    },
    getAutomationRuntime: readAutomationRuntime,
    handlers: {
      onNewChat: () => sendWhenReady(showOrCreateMainWindow(), 'shortcuts:action', 'newConversation'),
      onOpenApp: () => showOrCreateMainWindow(),
      onOpenAutomations: () => openNotificationRoute({ automationId: '' }),
      onOpenAutomationRun: (target) => openNotificationRoute(target),
      onToggleAutomations: (paused) => { void classicCoreBridge.routineSetPaused({ paused }).catch(() => {}); },
      onOpenBot: (payload) => openNotificationRoute({ ...payload, source: 'project-agent-notification' }),
      onOpenSettings: () => sendWhenReady(showOrCreateMainWindow(), 'tray:navigate', { kind: 'settings' }),
      onQuit: () => app.quit(),
    },
    isProjectAgentEnabled: () => true,
    listNeedsYouBots: () => getProjectAgentDirectory().listNeedsYouBots?.(),
    getNeedsYouCount: () => getProjectAgentDirectory().readNeedsYouCount?.() ?? 0,
  });
  if (!controller.isActive()) { popover.destroy(); return { controller, popover: null }; }
  return { controller, popover };
}
