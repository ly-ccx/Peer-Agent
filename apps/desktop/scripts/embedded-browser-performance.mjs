import { setupElectronFixtureWindows, mapElectronTestWindow } from '../electron/main/electron-test-window.cjs';
// Measures the Electron host seam on real webview guests. Only the fixture registers a local file.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { verifyEmbeddedLifecycle } from './embedded-browser-lifecycle.mjs';
import { createEmbeddedBrowserHost } from '../electron/main/embedded-browser-host.mjs';

async function collect(electron, root) {
  const { app, BrowserWindow, webContents } = electron;
  const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
  app.setPath('home', root);
  app.setPath('userData', root);
  await app.whenReady();
  const win = createWindow({
    width: 900,
    height: 650,
    webPreferences: { webviewTag: true, sandbox: true, nodeIntegration: false, contextIsolation: true },
  });
  // This probe benchmarks admission through the real visible-host gate.
  if (!win.isVisible()) mapElectronTestWindow(win);
  const guestUrl = pathToFileURL(path.join(root, 'fixture.html')).href;
  await writeFile(path.join(root, 'fixture.html'), '<!doctype html><label>Station note <input autofocus></label>');
  await writeFile(
    path.join(root, 'host.html'),
    '<!doctype html><title>Browser latency fixture</title><main></main>',
  );
  await win.loadFile(path.join(root, 'host.html'));
  await verifyEmbeddedLifecycle({ win, electron });
  const owner = {
    connection: 'benchmark-connection',
    bot: 'benchmark-owner',
    conversation: 'benchmark-chat',
    targetKey: 'browser',
  };
  const context = { connection: owner.connection, signal: new AbortController().signal };
  let source;
  const host = createEmbeddedBrowserHost({
    ensureGuest: async () => source,
    isOwned: (entry, wc) => entry === source && wc.hostWebContents === win.webContents,
    isForeground: () => win.isVisible(),
    publish() {},
  });
  const cold = [],
    hot = [],
    takeover = [];
  let postReceiptWrites = 0;
  async function sample(times, wc, drain) {
    const start = performance.now();
    const { lease, visible } = await host.handlers['host.browser.attach'](
      {
        ...owner,
        stagingProfile: 'managed-1234567890abcdef',
      },
      context,
    );
    times.push(performance.now() - start);
    assert.ok(visible && wc.debugger.isAttached());
    let id = 0;
    const call = (method, payload, sessionId = null) =>
      host.handlers['host.browser.' + method](
        {
          address: { lease, requestId: String(++id), sessionId },
          payload,
        },
        context,
      );
    if (drain) {
      let outstanding = 0,
        issued = 0;
      const send = wc.debugger.sendCommand.bind(wc.debugger);
      wc.debugger.sendCommand = (method, ...args) => {
        const command = send(method, ...args);
        if (method !== 'Input.insertText') return command;
        issued++;
        outstanding++;
        return command.finally(() => {
          outstanding--;
        });
      };
      try {
        const write = () =>
          call(
            'command',
            { method: 'Input.insertText', params: { text: 'x' }, targetId: lease.generation },
            lease.generation,
          );
        const writing = write();
        assert.equal(outstanding, 1);
        const before = performance.now();
        const receipt = await host.control(win.webContents, { tab: lease.tab, action: 'takeover' });
        takeover.push(performance.now() - before);
        assert.ok(receipt.ok && receipt.phase === 'UserTakeover');
        assert.equal(outstanding, 0);
        assert.ok((await writing).result);
        const beforeRejected = issued;
        assert.equal((await write()).error, 'PAUSED');
        postReceiptWrites += issued - beforeRejected;
      } finally {
        wc.debugger.sendCommand = send;
      }
    }
    assert.equal((await call('unbind', {})).result.unbound, true);
  }
  try {
    for (let i = 0; i < 30; i++) {
      const partition = 'timing-' + i;
      const id = await win.webContents.executeJavaScript(`new Promise(resolve => {
        const guest = document.createElement('webview');
        guest.partition = ${JSON.stringify(partition)};
        guest.addEventListener('dom-ready', () => resolve(guest.getWebContentsId()), { once: true });
        guest.src = ${JSON.stringify(guestUrl)};
        document.querySelector('main').replaceChildren(guest);
      })`);
      const wc = webContents.fromId(id);
      source = {
        wc,
        sender: win.webContents,
        visible: win.isVisible(),
        bot: owner.bot,
        conversation: owner.conversation,
        tab: partition,
      };
      await sample(cold, wc, false);
      await sample(hot, wc, true);
    }
    const stats = (samples) => {
      const sorted = [...samples].sort((a, b) => a - b);
      const quantile = (fraction) => sorted[Math.ceil(fraction * sorted.length) - 1];
      return { samples, p50Ms: quantile(0.5), p95Ms: quantile(0.95) };
    };
    const result = {
      electron: process.versions.electron,
      p05: { cold: stats(cold), hot: stats(hot) },
      p06: stats(takeover),
      postReceiptWrites,
    };
    console.log(JSON.stringify(result));
    assert.equal(postReceiptWrites, 0);
    assert.ok(result.p05.cold.p95Ms <= 80 && result.p05.hot.p95Ms <= 80);
    assert.ok(result.p06.p95Ms <= 300);
  } finally {
    win.destroy();
  }
}

if (process.versions.electron) {
  const electron = await import('electron');
  void collect(electron, process.env.PEER_BROWSER_PERF_ROOT).then(
    () => electron.app.exit(0),
    (error) => {
      console.error(error);
      electron.app.exit(1);
    },
  );
} else {
  const root = await mkdtemp(path.join(tmpdir(), 'peer-embedded-perf-'));
  try {
    const { default: binary } = await import('electron');
    const env = { ...process.env, PEER_BROWSER_PERF_ROOT: root, PEER_AGENT_HOME: root, TMPDIR: root };
    delete env.ELECTRON_RUN_AS_NODE;
    const run = spawnSync(binary, [fileURLToPath(import.meta.url)], { env, stdio: 'inherit', timeout: 120000 });
    if (run.error) throw run.error;
    assert.equal(run.status, 0);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}
