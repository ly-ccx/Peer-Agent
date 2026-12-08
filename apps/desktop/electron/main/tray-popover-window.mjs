import {
  TRAY_POPOVER_MAX_HEIGHT,
  TRAY_POPOVER_MIN_HEIGHT,
  TRAY_POPOVER_WIDTH,
  resolveTrayPopoverBounds,
} from './tray-popover-model.mjs';

export const TRAY_POPOVER_IDLE_DESTROY_MS = 60_000;
const CLICK_SUPPRESS_MS = 180;

export function trayPopoverLocation(rendererLocation) {
  const url = new URL(rendererLocation);
  url.searchParams.set('surface', 'tray-popover');
  return url.toString();
}

export function trayPopoverMayShow(env = process.env) {
  return env.PEER_ELECTRON_SHOW_WINDOW !== '0';
}

/**
 * Lazy status popover. No BrowserWindow exists until the first tray click.
 * A hidden window is destroyed after a minute so idle RSS returns to baseline.
 */
export function createTrayPopoverController({
  BrowserWindow,
  screen,
  preloadPath,
  rendererLocation,
  registerWindow,
  getSnapshot,
  onAction,
  mayShow = trayPopoverMayShow(),
  platform = process.platform,
  now = Date.now,
  schedule = setTimeout,
  clearSchedule = clearTimeout,
} = {}) {
  let window = null;
  let anchor = null;
  let destroyTimer = null;
  let suppressUntil = 0;
  let snapshotRevision = 0;
  let created = false;
  let revealed = false;

  function clearDestroyTimer() {
    if (destroyTimer === null) return;
    clearSchedule(destroyTimer);
    destroyTimer = null;
  }

  function armDestroyTimer() {
    clearDestroyTimer();
    destroyTimer = schedule(() => {
      destroyTimer = null;
      destroyWindow();
    }, TRAY_POPOVER_IDLE_DESTROY_MS);
    destroyTimer.unref?.();
  }

  function destroyWindow() {
    clearDestroyTimer();
    revealed = false;
    const current = window;
    window = null;
    if (!current || current.isDestroyed?.()) return;
    try { current.destroy(); } catch { /* already gone */ }
  }

  function isOpen() {
    return revealed && Boolean(window) && window.isDestroyed?.() !== true;
  }

  function workAreaFor(bounds) {
    const display = screen?.getDisplayMatching?.(bounds)
      ?? screen?.getDisplayNearestPoint?.({
        x: Math.round((bounds?.x ?? 0) + (bounds?.width ?? 0) / 2),
        y: Math.round((bounds?.y ?? 0) + (bounds?.height ?? 0) / 2),
      });
    return display?.workArea ?? display?.bounds ?? { x: 0, y: 0, width: 1440, height: 900 };
  }

  function place(height) {
    if (!window || window.isDestroyed?.()) return;
    const bounds = resolveTrayPopoverBounds({
      trayBounds: anchor,
      workArea: workAreaFor(anchor),
      width: TRAY_POPOVER_WIDTH,
      height,
    });
    window.setBounds?.(bounds);
  }

  function hide() {
    if (!window || window.isDestroyed?.()) return;
    revealed = false;
    suppressUntil = now() + CLICK_SUPPRESS_MS;
    if (window.isVisible?.()) window.hide?.();
    armDestroyTimer();
  }

  function ensure() {
    if (window && window.isDestroyed?.() !== true) return window;
    if (typeof BrowserWindow !== 'function' || !rendererLocation || !preloadPath) return null;
    const mac = platform === 'darwin';
    window = new BrowserWindow({
      width: TRAY_POPOVER_WIDTH,
      height: TRAY_POPOVER_MIN_HEIGHT,
      useContentSize: true,
      frame: false,
      resizable: false,
      movable: false,
      minimizable: false,
      maximizable: false,
      fullscreenable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      show: false,
      hasShadow: false,
      transparent: mac,
      ...(mac ? {
        backgroundColor: '#00000000',
        vibrancy: 'menu',
        visualEffectState: 'active',
        hiddenInMissionControl: true,
        type: 'panel',
      } : {}),
      webPreferences: {
        preload: preloadPath,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        webviewTag: false,
      },
    });
    created = true;
    window.setAlwaysOnTop?.(true, 'pop-up-menu');
    registerWindow?.({
      window,
      role: 'tray-popover',
      allowedLocations: [rendererLocation],
    });
    window.on?.('blur', () => {
      if (window?.isVisible?.()) hide();
    });
    void window.loadURL?.(trayPopoverLocation(rendererLocation));
    return window;
  }

  function show(bounds) {
    if (bounds) anchor = bounds;
    clearDestroyTimer();
    const current = ensure();
    if (!current) return null;
    revealed = true;
    place(current.getBounds?.().height || TRAY_POPOVER_MIN_HEIGHT);
    // Hidden test runs never call show(). Arm idle teardown immediately
    // because blur will not fire on a window that stays invisible.
    if (!mayShow) armDestroyTimer();
    return current;
  }

  function toggle(bounds) {
    if (now() < suppressUntil && !isOpen()) {
      suppressUntil = 0;
      return false;
    }
    if (isOpen()) {
      hide();
      return false;
    }
    show(bounds);
    void publish();
    return true;
  }

  async function snapshot() {
    return getSnapshot?.() ?? null;
  }

  async function publish() {
    if (!window || window.isDestroyed?.()) return;
    const revision = ++snapshotRevision;
    const next = await snapshot();
    if (revision !== snapshotRevision || !window || window.isDestroyed?.()) return;
    window.webContents?.send?.('tray:snapshot-changed', next);
  }

  function layout(payload) {
    const requested = Number(payload?.height);
    const height = Math.min(
      TRAY_POPOVER_MAX_HEIGHT,
      Math.max(TRAY_POPOVER_MIN_HEIGHT, Number.isFinite(requested) ? Math.ceil(requested) : TRAY_POPOVER_MIN_HEIGHT),
    );
    place(height);
    if (mayShow && revealed && window && window.isDestroyed?.() !== true && window.isVisible?.() !== true) {
      clearDestroyTimer();
      window.show?.();
      window.focus?.();
    }
  }

  async function act(action) {
    hide();
    if (!action || action.action === 'dismiss') return { ok: true };
    const result = await onAction?.(action);
    if (action.action === 'toggle-automations') void publish();
    return result ?? { ok: true };
  }

  return {
    isCreated: () => created && Boolean(window) && window.isDestroyed?.() !== true,
    wasCreated: () => created,
    isOpen,
    toggle,
    hide,
    show,
    snapshot,
    publish,
    layout,
    act,
    destroy: () => {
      suppressUntil = 0;
      destroyWindow();
    },
  };
}
