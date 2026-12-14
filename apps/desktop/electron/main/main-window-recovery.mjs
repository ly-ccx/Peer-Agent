import { appendFile, mkdir, rename, stat } from 'node:fs/promises';
import path from 'node:path';
import { recoveryUrl } from './recovery-page.mjs';

const states = new WeakMap();
const healthy = wc => wc && !wc.isDestroyed?.() && !wc.isCrashed?.();
export function isUiSenderReady(wc) {
  if (!healthy(wc)) return false;
  const state = states.get(wc);
  return state ? state.phase === 'ready' : !wc.isLoadingMainFrame?.();
}

export function isWindowReadyForUi(win) {
  if (!win || win.isDestroyed?.()) return false;
  if (win.__peerAgentMainWindow && !states.has(win.webContents)) return false;
  return isUiSenderReady(win.webContents);
}

export function getReadyUiWindows(BrowserWindow) {
  return BrowserWindow.getAllWindows().filter(isWindowReadyForUi);
}

// Navigation intents can wait for the current initial load only.
export function sendWhenReady(win, channel, payload) {
  const state = states.get(win?.webContents);
  if (isWindowReadyForUi(win)) win.webContents.send(channel, payload);
  else if (state?.phase === 'loading') state.intents.set(channel, payload);
}

export function diagnosticWriter(home, name) {
  const dir = path.join(home, 'diagnostics');
  const file = path.join(dir, name);
  let writing = Promise.resolve();
  return record => {
    writing = writing.then(async () => {
      await mkdir(dir, { recursive: true });
      if ((await stat(file).catch(() => null))?.size >= 512 * 1024) await rename(file, file + '.1');
      await appendFile(file, JSON.stringify(record) + '\n', { mode: 0o600 });
    }).catch(() => {});
    return writing;
  };
}

const reasons = new Set(['clean-exit', 'abnormal-exit', 'killed', 'crashed', 'oom', 'launch-failed',
  'integrity-failure', 'unresponsive', 'responsive', 'load-failed', 'fallback-failed']);

export function createMainWindowRecovery({ app, win, WebContentsView, loadRendererWindow, log, nativeFallback,
  delays = [500, 2000], reveal = () => {}, invalidate = () => {} }) {
  const wc = win.webContents;
  const state = { phase: 'loading', generation: 0, intents: new Map() };
  states.set(wc, state);
  let crashes = [];
  let timer;
  let quitting = false;
  let closing = false;
  let view;
  let consecutiveFailures = 0;
  const stopped = () => quitting || closing || win.isDestroyed() || wc.isDestroyed();
  function record(reason, exitCode, action) {
    log({ timestamp: new Date().toISOString(), reason: reasons.has(reason) ? reason : 'unknown',
      exitCode: Number.isInteger(exitCode) ? exitCode : null, appVersion: app.getVersion(),
      generation: state.generation, attempt: crashes.length, action });
  }
  const resize = () => {
    const [width, height] = win.getContentSize();
    view?.setBounds({ x: 0, y: 0, width, height });
  };
  function detach() {
    const old = view;
    view = null;
    if (!old) return;
    win.off('resize', resize);
    if (!win.isDestroyed()) win.contentView.removeChildView(old);
    if (!old.webContents.isDestroyed()) old.webContents.close();
  }
  function retry() {
    if (stopped() || state.phase !== 'fallback') return;
    crashes = [];
    consecutiveFailures = 0;
    detach();
    load();
  }
  function offline(reason) {
    state.phase = 'fallback';
    const generation = state.generation;
    let failed = false;
    function fail() {
      if (failed || stopped() || generation !== state.generation || state.phase !== 'fallback') return;
      failed = true;
      detach();
      record('fallback-failed', null, 'dialog');
      void nativeFallback(retry, () => { if (!stopped() && generation === state.generation) win.close(); });
    }
    try {
      view = new WebContentsView({ webPreferences: { backgroundThrottling: false, sandbox: true, contextIsolation: true, nodeIntegration: false } });
      win.contentView.addChildView(view);
      resize();
      win.on('resize', resize);
      const page = view.webContents;
      page.on('will-navigate', event => event.preventDefault());
      page.setWindowOpenHandler(({ url }) => {
        setImmediate(() => {
          if (stopped() || view?.webContents !== page) return;
          if (url === 'about:blank?retry') retry();
          if (url === 'about:blank?close') win.close();
        });
        return { action: 'deny' };
      });
      page.on('render-process-gone', fail);
      page.on('did-fail-load', (_e, code, _desc, _url, main) => { if (main && code !== -3) fail(); });
      page.once('did-finish-load', () => {
        if (view?.webContents === page && !stopped()) {
          reveal();
          if (win.isFocused()) page.focus();
        }
      });
      void page.loadURL(recoveryUrl(reason, new Date())).catch(fail);
    } catch { fail(); }
  }
  function failure(reason, code) {
    if (stopped() || !['ready', 'loading'].includes(state.phase)) return;
    clearTimeout(timer);
    state.phase = 'recovering';
    state.intents.clear();
    invalidate(wc);
    if (reason === 'clean-exit') return;
    const now = Date.now();
    crashes = crashes.filter(value => now - value < 60_000);
    crashes.push(now);
    if (reason === 'load-failed') consecutiveFailures++;
    const fallback = crashes.length >= 3 || consecutiveFailures >= 2;
    record(reason, code, fallback ? 'fallback' : 'reload');
    if (fallback) offline(reason);
    else timer = setTimeout(load, delays[crashes.length - 1]);
  }
  function load() {
    if (stopped()) return;
    state.intents.clear();
    clearTimeout(timer);
    state.phase = 'loading';
    const generation = ++state.generation;
    const rejected = error => {
      if (state.generation === generation && state.phase === 'loading' && error?.errno !== -3 && error?.code !== 'ERR_ABORTED') {
        failure('load-failed', error?.errno);
      }
    };
    try { Promise.resolve(loadRendererWindow(win)).catch(rejected); } catch (error) { rejected(error); }
  }
  wc.on('did-start-navigation', event => {
    if (event.isMainFrame && !event.isSameDocument && state.phase === 'ready') {
      clearTimeout(timer);
      state.phase = 'loading';
      state.generation++;
      invalidate(wc);
    }
  });
  wc.on('did-finish-load', () => {
    if (stopped() || !healthy(wc) || state.phase !== 'loading') return;
    state.phase = 'ready';
    for (const [channel, payload] of state.intents) sendWhenReady(win, channel, payload);
    state.intents.clear();
    consecutiveFailures = 0;
    timer = setTimeout(() => { crashes = []; }, 60_000);
    timer.unref();
  });
  wc.on('render-process-gone', (_e, details) => failure(details.reason, details.exitCode));
  wc.on('did-fail-load', (_e, code, _desc, _url, main) => {
    if (main && code !== -3) failure('load-failed', code);
  });
  for (const name of ['responsive', 'unresponsive']) wc.on(name, () => record(name, null, 'diagnostic'));
  const child = (_e, details) => record(details.reason, details.exitCode, 'child-process-gone');
  const quit = () => { quitting = true; clearTimeout(timer); };
  app.on('before-quit', quit);
  app.on('child-process-gone', child);
  win.on('close', event => {
    closing = true;
    queueMicrotask(() => { if (event.defaultPrevented) closing = false; });
  });
  win.once('closed', () => {
    state.phase = 'closed';
    state.intents.clear();
    clearTimeout(timer);
    detach();
    app.off('before-quit', quit);
    app.off('child-process-gone', child);
  });
  return { load, state, get page() { return view?.webContents; } };
}
