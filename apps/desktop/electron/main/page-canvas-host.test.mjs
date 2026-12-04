import assert from 'node:assert/strict';
import test from 'node:test';
import os from 'node:os';
import path from 'node:path';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { launchElectronTest, electronTestWindowModule } from '../../scripts/electron-test-launch.mjs';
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
  async (t) => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'peer-page-canvas-'));
    t.after(() => rm(root, { recursive: true, force: true }));
    await mkdir(path.join(root, 'chromium'));
    const requests = [];
    const server = createServer((req, res) => {
      requests.push(req.url);
      res.end();
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    t.after(() => new Promise((resolve) => server.close(resolve)));
    const endpoint = 'http://127.0.0.1:' + server.address().port;
    const content =
      '<style>body{color:rgb(21,51,81)}</style><svg width="8" height="8"></svg><canvas width="2" height="2"></canvas><script>document.querySelector("canvas").getContext("2d").fillRect(0,0,2,2)</script>';
    const entry = path.join(root, 'entry.mjs');
    await writeFile(
      entry,
      `
    import {app,BrowserWindow,session} from 'electron';
    import { setupElectronFixtureWindows } from ${JSON.stringify(electronTestWindowModule.href)};
    import {installPageCanvasHost,preparePageCanvas} from ${JSON.stringify(new URL('./page-canvas-host.mjs', import.meta.url).href)};
    const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
    app.setPath('home',${JSON.stringify(root)});app.setPath('userData',${JSON.stringify(path.join(root, 'chromium'))});
    app.whenReady().then(async () => {
    const win=createWindow({webPreferences:{webviewTag:true,sandbox:true,contextIsolation:true,nodeIntegration:false}});
    installPageCanvasHost(win.webContents,session);
    await win.loadURL('data:text/html,<body></body>');
    const fakeRead=async()=>({ok:true,record:{},version:{revision:1,format:'html_canvas'},content:${JSON.stringify(content)}});
    const request={pageId:'page',revision:1};
    globalThis.denied=await preparePageCanvas({sender:win.webContents,senderFrame:{}},request,fakeRead);
    const result=await preparePageCanvas({sender:win.webContents,senderFrame:win.webContents.mainFrame},request,fakeRead);
    await win.webContents.executeJavaScript("const v=document.createElement('webview');v.partition="+JSON.stringify(result.partition)+";v.src='about:blank';document.body.append(v)");
    });
  `,
    );
    const app = await launchElectronTest({
      args: [entry],
      env: { ...process.env, PEER_AGENT_HOME: root },
      timeout: 20000,
    });
    t.after(() => app.close());
    await app.firstWindow();
    let observation;
    for (let i = 0; i < 100; i++) {
      observation = await app.evaluate(async ({ webContents }) => {
        const guest = webContents.getAllWebContents().find((wc) => wc.getType() === 'webview');
        const frame = guest?.mainFrame.frames.find((frame) => frame.url === 'about:srcdoc');
        if (!frame) return null;
        const facts = await frame.executeJavaScript(`(()=>{
        if (!document.body) return null;
        return {
          color:getComputedStyle(document.body).color,svg:!!document.querySelector('svg'),
          pixel:document.querySelector('canvas')?.getContext('2d').getImageData(0,0,1,1).data[3],
          api:typeof window.peerAgent,node:typeof window.require,origin:self.origin
        };
      })()`);
        if (!facts) return null;
        return {
          facts,
          sandbox: await guest.executeJavaScript("document.querySelector('iframe').sandbox.value"),
          prefs: guest.getLastWebPreferences(),
          denied: globalThis.denied,
        };
      });
      if (observation?.facts.pixel === 255) break;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    assert.ok(observation, 'sandbox frame mounted');
    assert.equal(observation.facts.pixel, 255);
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
    const results = await app.evaluate(async ({ webContents }, url) => {
      const guest = webContents.getAllWebContents().find((wc) => wc.getType() === 'webview');
      const frame = guest.mainFrame.frames[0];
      return frame.executeJavaScript(`(async()=>{
      let blocked=false;try{await fetch(${JSON.stringify(url)})}catch{blocked=true}
      const popup=window.open(${JSON.stringify(url)})===null;
      window.location.assign(${JSON.stringify(url)});
      return {blocked,popup};
    })()`);
    }, endpoint);
    assert.deepEqual(results, { blocked: true, popup: true });
    // Exercise session policy outside the iframe too, where its CSP cannot block the request first.
    const outer = await app.evaluate(async ({ webContents, BrowserWindow }, url) => {
      const guest = webContents.getAllWebContents().find((w) => w.getType() === 'webview');
      const parent = BrowserWindow.getAllWindows()[0].webContents;
      const blocked = await guest.executeJavaScript(
        `fetch(${JSON.stringify(url)},{mode:'no-cors'}).then(()=>false,()=>true)`,
      );
      const noPopup = await guest.executeJavaScript(`window.open(${JSON.stringify(url)})===null`);
      await guest.executeJavaScript(`location.assign(${JSON.stringify(url)})`);
      return {
        blocked,
        noPopup,
        separate: guest.session !== parent.session,
        storage: guest.session.storagePath ?? null,
      };
    }, endpoint);
    assert.deepEqual(outer, { blocked: true, noPopup: true, separate: true, storage: null });
    await new Promise((resolve) => setTimeout(resolve, 150));
    assert.deepEqual(requests, []);
    assert.equal(
      await app.evaluate(
        ({ webContents }) =>
          webContents.getAllWebContents().find((w) => w.getType() === 'webview').mainFrame.frames[0].url,
      ),
      'about:srcdoc',
    );
  },
);
