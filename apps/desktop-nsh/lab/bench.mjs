import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { once } from 'node:events';
import { setTimeout as wait } from 'node:timers/promises';
import { execFileSync } from 'node:child_process';
import { cpSync, rmSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import assert from 'node:assert/strict';

const [native, electron, file, count = '3'] = process.argv.slice(2);
const core = electron + '/Contents/Resources/bin/peer-native';
const results = [];
function tree(pid) {
  const rows = execFileSync('/bin/ps', ['-axo', 'pid=,ppid=,rss=,comm='], {
    encoding: 'utf8',
  })
    .trim()
    .split('\n')
    .map((line) => line.trim().split(/\s+/));
  const all = [];
  function collect(id) {
    const row = rows.find((v) => +v[0] === id);
    if (row) {
      all.push({
        pid: id,
        rssKiB: +row[2],
        name: row.slice(3).join(' ').split('/').pop(),
      });
      for (const sub of rows.filter((v) => +v[1] === id)) collect(+sub[0]);
    }
  }
  collect(pid);
  return all;
}

async function inspector(child) {
  const endpoint = await new Promise((resolve, reject) => {
    child.stderr.on('data', (chunk) => {
      const url = String(chunk).match(/ws:\/\/127\.0\.0\.1:\d+\/[a-f0-9-]+/);
      if (url) resolve(url[0]);
      else console.error(String(chunk).slice(0, 260));
    });
    child.once('exit', () => reject(Error('Electron exited before inspector')));
    setTimeout(() => reject(Error('No inspector')), 9000).unref();
  });
  const ws = new WebSocket(endpoint);
  await once(ws, 'open');
  let id = 0;
  const evaluate = async (expression) => {
    ws.send(
      JSON.stringify({
        id: ++id,
        method: 'Runtime.evaluate',
        params: {
          expression,
          awaitPromise: expression === check,
          returnByValue: true,
        },
      }),
    );
    for (;;) {
      const [event] = await once(ws, 'message', {
        signal: AbortSignal.timeout(15000),
      });
      const result = JSON.parse(event.data);
      if (result.id !== id) continue;
      if (result.error || result.result.exceptionDetails)
        throw Error(JSON.stringify(result).slice(0, 800));
      return result.result.result.value;
    }
  };
  return { evaluate, ws };
}

const requireElectron = "process.mainModule.require('electron')";
const check = `(async()=>{
  const {app,BrowserWindow}=${requireElectron};
  await app.whenReady();
  let win;
  for(let i=0;i<1200;i++){
    win=BrowserWindow.getAllWindows().find(w=>w.__peerAgentMainWindow);
    if(win && !win.webContents.isLoadingMainFrame() && win.webContents.getURL().includes('index.html'))break;
    await new Promise(r=>setTimeout(r,5));
  }
  const result=await win.webContents.executeJavaScript(\`(async()=>{
    while(!document.getElementById('root')?.childElementCount || !document.body.innerText.includes("Peer Desktop")) await new Promise(r=>setTimeout(r,5));
    const m=await window.peerAgent.runtimeManifestsList();
    await new Promise(r=>requestAnimationFrame(r));
    return {manifests:m.manifests.length,rendered:true};
  })()\`);
  return {...result,userData:app.getPath('userData'),windowVisible:win.isVisible(),windowFocused:win.isFocused()};
})()`;
async function measure(box, kind) {
  const mac = kind === 'nsh';
  const args = mac
    ? []
    : [
        '--inspect=127.0.0.1:0',
        '--disable-error-dialogs',
        // Chromium cannot enter its child sandbox inside the lab's outer macOS sandbox.
        // Never pass these flags to an ordinary desktop session.
        '--no-sandbox',
        '--proxy-server=http://127.0.0.1:1',
        '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
        '--user-data-dir=' + box.root + '/chromium',
        '--password-store=basic',
        '--disable-background-networking',
        '--disable-component-update',
        '--no-first-run',
      ];
  const t = performance.now();
  const child = box.launch(
    mac ? native : electron + '/Contents/MacOS/Peer Agent',
    args,
    {
      PEER_NATIVE: mac
        ? native.replace(/MacOS\/peer-nsh$/, 'Resources/bin/peer-native')
        : core,
      PEER_CORE_DAEMON: mac ? '0' : '1',
    },
  );
  const done = once(child, 'exit');
  let inspectorSession, processes, stop, record;
  try {
    let result;
    if (mac) {
      let manifests;
      child.stderr.pipe(process.stderr);
      for await (const line of createInterface({ input: child.stdout })) {
        if (!line.startsWith('{')) continue;
        const msg = JSON.parse(line);
        if (msg.manifests) manifests = msg.manifests;
        if (msg.ready) {
          result = { ...msg, manifests };
          break;
        }
      }
    } else {
      child.stdout.on('data', (buf) =>
        console.error(String(buf).slice(0, 130)),
      );
      inspectorSession = await inspector(child);
      await wait(100);
      for (let j = 0; j < 250; j++) {
        if (
          await inspectorSession.evaluate(
            "typeof process!=='undefined' && !!process.mainModule && typeof setImmediate==='function' && process.mainModule.require('electron').app?.isReady()",
          )
        )
          break;
        await wait(5);
      }
      result = await inspectorSession.evaluate(check);
    }
    const ms = performance.now() - t;
    console.error(kind, ms, result);
    assert.equal(result.manifests, 48);
    assert.equal(result.windowVisible, false);
    assert.equal(result.windowFocused, false);
    if (!mac)
      assert.ok(
        result.userData.replace(/^\/private/, '').startsWith(box.root + '/'),
      );
    await wait(5000);
    processes = tree(child.pid);
    assert.ok(processes.some((p) => p.name === 'peer-native'));
    if (!mac)
      assert.ok(
        await inspectorSession.evaluate(
          `${requireElectron}.BrowserWindow.getAllWindows().every(w=>!w.isVisible()&&!w.isFocused())`,
        ),
      );
    record = {
      kind,
      readyMs: ms,
      mainRssMiB: processes[0].rssKiB / 1024,
      uiRssMiB:
        (mac
          ? processes[0]
          : processes.find((p) => p.name.includes('(Renderer)'))
        ).rssKiB / 1024,
      treeRssMiB: processes.reduce((a, p) => a + p.rssKiB, 0) / 1024,
      processes,
      ...result,
      userData: undefined,
    };
  } finally {
    stop = performance.now();
    if (child.exitCode === null && !child.signalCode) {
      if (mac) child.stdin.end('quit\n');
      else if (inspectorSession) {
        try {
          await inspectorSession.evaluate(
            `setImmediate(()=>${requireElectron}.app.quit());true`,
          );
        } catch (e) {
          console.error(e);
          child.kill('SIGTERM');
        } finally {
          inspectorSession.ws.close();
        }
      } else child.kill('SIGTERM');
    }
    const exit = await done;
    if (processes) {
      while (
        processes.some((p) => {
          try {
            process.kill(p.pid, 0);
            return true;
          } catch {
            return false;
          }
        })
      ) {
        if (performance.now() - stop > 6000)
          throw Error('process still present');
        await wait(3);
      }
    }
    console.error('exit', exit);
    assert.deepEqual(exit, [0, null]);
  }
  record.exitMs = performance.now() - stop;
  results.push(record);
  writeFileSync(file, JSON.stringify(results, null, 2));
}

for (let i = 0; i < Number(count); i++)
  await isolated(async (box) => {
    await seed(box, core);
    cpSync(box.data, box.root + '/seed', { recursive: true });
    for (const kind of i % 2 ? ['electron', 'nsh'] : ['nsh', 'electron']) {
      rmSync(box.data, { recursive: true });
      cpSync(box.root + '/seed', box.data, { recursive: true });
      await measure(box, kind);
    }
  });
