import assert from 'node:assert/strict';
import test from 'node:test';
import os from 'node:os';
import path from 'node:path';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFile } from 'node:child_process';
import { once } from 'node:events';
import { promisify } from 'node:util';
import { launchElectronTest } from '../../scripts/electron-test-launch.mjs';
import { getDesktopIpcPolicy } from '../ipc/channels.mjs';
import { preparePageCanvas } from './page-canvas-host.mjs';

test('Canvas preparation requires the registered main frame and policy', async () => {
  const policy = getDesktopIpcPolicy('project-agent:prepare-page-canvas');
  assert.deepEqual(policy.allowedWindowRoles, ['main']);
  assert.equal(policy.framePolicy, 'top-frame');
  assert.equal(policy.originPolicy, 'app-origin');
  const frame = {};
  const result = await preparePageCanvas(
    { sender: { mainFrame: frame }, senderFrame: frame },
    { pageId: 'page', revision: 1 },
    () => assert.fail('unauthorized page read'),
  );
  assert.equal(result.code, 'SCOPE_DENIED');
});

test(
  'an ephemeral Electron Canvas paints offline and blocks network, navigation and host access',
  { timeout: 60000 },
  async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'peer-page-canvas-'));
    const requests = [];
    const server = createServer((req, res) => {
      requests.push(req.url);
      res.end();
    });
    let app;
    let testFailure;
    try {
      await mkdir(path.join(root, 'chromium'));
      await new Promise((resolve, reject) => {
        server.once('error', reject);
        server.listen(0, '127.0.0.1', resolve);
      });
      const endpoint = 'http://127.0.0.1:' + server.address().port;
      const entry = await writeCanvasFixture(root);
      app = await launchElectronTest({
        args: [entry],
        env: { ...process.env, PEER_AGENT_HOME: root, PEER_ELECTRON_SHOW_WINDOW: '0' },
        timeout: 20000,
      });
      await within(verifyCanvas(app, endpoint, requests), 20000, 'Canvas verification timed out');
    } catch (error) {
      testFailure = error;
      throw error;
    } finally {
      try {
        await cleanupCanvas(app, server, root);
      } catch (cleanupError) {
        if (testFailure) {
          throw new AggregateError(
            [testFailure, cleanupError],
            `${testFailure.message}\nCanvas teardown failed. ${cleanupError.message}`,
          );
        }
        throw cleanupError;
      }
    }
  },
);

async function cleanupCanvas(app, server, root) {
  try {
    if (app) await closeElectron(app);
  } finally {
    try {
      if (server.listening) {
        const closed = once(server, 'close');
        server.close();
        server.closeAllConnections();
        await closed;
      }
    } finally {
      await rm(root, { recursive: true, force: true, maxRetries: 3 });
    }
  }
}

async function within(work, timeout, message) {
  let timer;
  const timedOut = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), timeout);
  });
  try {
    return await Promise.race([work, timedOut]);
  } finally {
    clearTimeout(timer);
  }
}

async function closeElectron(app) {
  const child = app.process();
  const running = () => child.exitCode === null && child.signalCode === null;
  const closed = running() ? once(child, 'close') : Promise.resolve();
  try {
    await within(Promise.all([app.close(), closed]), 4000, 'Electron graceful shutdown timed out');
  } catch (error) {
    if (running()) {
      // Playwright launches Electron as a dedicated process group on POSIX.
      if (process.platform === 'win32') {
        await promisify(execFile)('taskkill.exe', ['/pid', String(child.pid), '/T', '/F'], {
          windowsHide: true,
          timeout: 4000,
        }).catch((killError) => {
          if (running()) throw killError;
        });
      } else {
        try {
          process.kill(-child.pid, 'SIGKILL');
        } catch (signalError) {
          if (signalError.code !== 'ESRCH') throw signalError;
        }
      }
    }
    await within(closed, 4000, 'Electron child did not exit after forced shutdown');
    throw error;
  }
}

async function writeCanvasFixture(root) {
  const content =
    '<style>body{color:rgb(21,51,81)}</style><svg width="8" height="8"></svg><canvas width="2" height="2"></canvas><script>document.querySelector("canvas").getContext("2d").fillRect(0,0,2,2)</script>';
  const entry = path.join(root, 'entry.mjs');
  await writeFile(
    entry,
    `
    import {app,BrowserWindow,session,webFrameMain} from 'electron';
    import {installPageCanvasHost,preparePageCanvas} from ${JSON.stringify(new URL('./page-canvas-host.mjs', import.meta.url).href)};
    app.dock?.hide();
    app.setPath('home',${JSON.stringify(root)});app.setPath('userData',${JSON.stringify(path.join(root, 'chromium'))});
    globalThis.canvasFixture = app.whenReady().then(async () => {
      const win = new BrowserWindow({
        show:false,
        paintWhenInitiallyHidden:true,
        webPreferences:{webviewTag:true,sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false},
      });
      const loaded = new Promise((resolve) => {
        win.webContents.once('did-attach-webview', (_event, guest) => {
          const onFrameLoad = (_event, isMainFrame, processId, routingId) => {
            const frame = webFrameMain.fromId(processId, routingId);
            if (isMainFrame || frame?.url !== 'about:srcdoc') return;
            guest.off('did-frame-finish-load', onFrameLoad);
            resolve({guest, frame});
          };
          guest.on('did-frame-finish-load', onFrameLoad);
        });
      });
      installPageCanvasHost(win.webContents,session);
      await win.loadURL('data:text/html,<body></body>');
      const fakeRead=async()=>({ok:true,record:{},version:{revision:1,format:'html_canvas'},content:${JSON.stringify(content)}});
      const request={pageId:'page',revision:1};
      const denied=await preparePageCanvas({sender:win.webContents,senderFrame:{}},request,fakeRead);
      const result=await preparePageCanvas({sender:win.webContents,senderFrame:win.webContents.mainFrame},request,fakeRead);
      if (!result.ok) throw new Error('Canvas preparation failed: '+result.code);
      await win.webContents.executeJavaScript("const v=document.createElement('webview');v.partition="+JSON.stringify(result.partition)+";v.src='about:blank';document.body.append(v)");
      return {win, denied, ...await loaded};
    });
    globalThis.canvasFixture.catch(() => {});
  `,
  );
  return entry;
}

async function verifyCanvas(app, endpoint, requests) {
  const observation = await app.evaluate(async () => {
    const { win, guest, frame, denied } = await globalThis.canvasFixture;
    const facts = await frame.executeJavaScript(`({
      color:getComputedStyle(document.body).color,svg:!!document.querySelector('svg'),
      pixel:document.querySelector('canvas')?.getContext('2d').getImageData(0,0,1,1).data[3],
      api:typeof window.peerAgent,node:typeof window.require,origin:self.origin
    })`);
    return {
      facts,
      visible: win.isVisible(),
      sandbox: await guest.executeJavaScript("document.querySelector('iframe').sandbox.value"),
      prefs: guest.getLastWebPreferences(),
      denied,
    };
  });
  assert.equal(observation.visible, false, 'Electron Canvas test window stays hidden');
  assert.deepEqual(observation.facts, {
    color: 'rgb(21, 51, 81)',
    svg: true,
    pixel: 255,
    api: 'undefined',
    node: 'undefined',
    origin: 'null',
  });
  assert.equal(observation.sandbox, 'allow-scripts');
  assert.equal(observation.prefs.nodeIntegration, false);
  assert.equal(observation.prefs.sandbox, true);
  assert.equal(observation.prefs.contextIsolation, true);
  assert.equal(observation.denied.code, 'SCOPE_DENIED');
  const results = await app.evaluate(async (_electron, url) => {
    const { frame } = await globalThis.canvasFixture;
    return frame.executeJavaScript(`(async()=>{
    let blocked=false;try{await fetch(${JSON.stringify(url)})}catch{blocked=true}
    const popup=window.open(${JSON.stringify(url)})===null;
    window.location.assign(${JSON.stringify(url)});
    return {blocked,popup};
  })()`);
  }, endpoint);
  assert.deepEqual(results, { blocked: true, popup: true });
  // Exercise session policy outside the iframe too, where its CSP cannot block the request first.
  const outer = await app.evaluate(async (_electron, url) => {
    const { win, guest } = await globalThis.canvasFixture;
    const blocked = await guest.executeJavaScript(
      `fetch(${JSON.stringify(url)},{mode:'no-cors'}).then(()=>false,()=>true)`,
    );
    const noPopup = await guest.executeJavaScript(`window.open(${JSON.stringify(url)})===null`);
    await guest.executeJavaScript(`location.assign(${JSON.stringify(url)})`);
    return {
      blocked,
      noPopup,
      separate: guest.session !== win.webContents.session,
      storage: guest.session.storagePath ?? null,
    };
  }, endpoint);
  assert.deepEqual(outer, { blocked: true, noPopup: true, separate: true, storage: null });
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.deepEqual(requests, []);
  assert.equal(
    await app.evaluate(async () => (await globalThis.canvasFixture).guest.mainFrame.frames[0].url),
    'about:srcdoc',
  );
}
