import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { once } from 'node:events';
import { setTimeout as wait } from 'node:timers/promises';
import { execFileSync } from 'node:child_process';
import { cpSync, rmSync, writeFileSync, readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import assert from 'node:assert/strict';

const [native, electron, file, count = '3'] = process.argv.slice(2);
const core = electron + '/Contents/Resources/bin/peer-native';
const results = [];
function cpu(processes) {
  const times = execFileSync(
    '/bin/ps',
    ['-p', processes.map((p) => p.pid).join(','), '-o', 'pid=,time='],
    { encoding: 'utf8' },
  );
  return Object.fromEntries(
    times
      .trim()
      .split('\n')
      .map((line) => {
        const [pid, time] = line.trim().split(/\s+/);
        return [
          pid,
          time.split(':').reduce((acc, n) => 60 * acc + Number(n), 0),
        ];
      }),
  );
}
const dashboard = readFileSync(
  new URL('../src/views/dashboard.html', import.meta.url),
  'utf8',
).replace('THEME', 'light');
const patch = process.env.LAB_PATCH
  ? readFileSync(process.env.LAB_PATCH, 'utf8')
  : '';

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
          awaitPromise: expression.startsWith('(async'),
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
    mac
      ? process.env.OLD_UI || native
      : electron + '/Contents/MacOS/Peer Agent',
    args,
    {
      PEER_NATIVE: mac
        ? native.replace(/MacOS\/peer-nsh$/, 'Resources/bin/peer-native')
        : core,
      PEER_CORE_DAEMON: process.env.OLD_UI ? '0' : '1',
      NSH_LAB_DIFF: mac ? patch : '',
    },
  );
  const done = once(child, 'exit');
  let inspectorSession, processes, stop, record;
  const events = [];
  const phases = [];
  let ids = [];
  const sample = (name) => {
    const data = mac
      ? JSON.parse(
          execFileSync('/usr/bin/python3', [
            'lab/tree.py',
            String(child.pid),
            ...ids.map(String),
          ]),
        )
      : { processes: tree(child.pid) };
    phases.push({
      name,
      processes: data.processes,
      treeMiB: data.processes.reduce((a, p) => a + p.rssKiB, 0) / 1024,
    });
  };
  const send = async (cmd, delay = 650) => {
    child.stdin.write(cmd + '\n');
    await wait(delay);
  };
  const renderer = async (script) => {
    const value = await inspectorSession.evaluate(
      `(async()=>{const win=${requireElectron}.BrowserWindow.getAllWindows().find(w=>w.__peerAgentMainWindow); if(win.isVisible()||win.isFocused())throw Error('window');return await win.webContents.executeJavaScript(${JSON.stringify(script)})})()`,
    );
    return value;
  };
  try {
    let result;
    if (mac) {
      let manifests;
      child.stderr.pipe(process.stderr);
      const lines = createInterface({ input: child.stdout });
      lines.on('line', (line) => {
        if (line.startsWith('{')) events.push(JSON.parse(line));
      });
      await new Promise((resolve, reject) => {
        lines.on('line', (line) => {
          if (!line.startsWith('{')) return;
          const msg = JSON.parse(line);
          if (msg.manifests) manifests = msg.manifests;
          if (msg.ready) {
            result = { ...msg, manifests };
            resolve();
          }
        });
        child.once('exit', () => reject(Error('UI exited before ready')));
      });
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
    const c0 = cpu(processes),
      t0 = performance.now();
    await wait(10000);
    const c1 = cpu(processes),
      elapsedMs = performance.now() - t0;
    const idle = processes.map(({ pid, name }) => ({
      name,
      pid,
      percent: ((c1[pid] - c0[pid]) * 100000) / elapsedMs,
    }));
    record = {
      elapsedMs,
      idle,
      phases,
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
    if (!process.env.OLD_UI && patch) {
      if (mac) {
        await send('variable');
        await send('up');
        await send('prepend');
        await send('stats', 100);
        sample('history');
        assert.ok(events.some((v) => v.height > 1800000));
        await send('diff');
        await send('usage');
        sample('diffUsage');
        assert.ok(events.some((v) => v.content > 10000));
        await send('usage');
        await send('home');
        sample('beforeCanvas');
        await send('canvas');
        sample('canvas');
        await send('home');
        sample('beforeWeb');
        await send('web', 1300);
        await send('web-pids', 200);
        ids = events.findLast((v) => v.webkitPids)?.webkitPids || [];
        assert.ok(ids.length === 3 && ids.every((id) => id > 1));
        sample('web');
        await send('home', 1000);
        sample('after1s');
        await wait(4000);
        sample('after5s');
        await send('stats', 150);
        record.probes = events.filter(
          (v) => v.nodes || v.webkitPids || v.webLoaded || v.position,
        );
      } else {
        // A separate, explicitly synthetic DOM control in the signed renderer.
        // It does not claim React's history or a product diff editor was mounted.
        const harness = readFileSync(
          new URL('./renderer-control.js', import.meta.url),
          'utf8',
        );
        assert.equal(await renderer(harness), 10000);
        await wait(650);
        sample('historyDOM');
        await renderer(
          'document.getElementById("nsh-lab").textContent=' +
            JSON.stringify(patch) +
            ';document.querySelector(".bot-usage-button").click();true',
        );
        await wait(950);
        record.usageExpanded = await renderer(
          'document.querySelector(".bot-usage-button").getAttribute("aria-expanded")',
        );
        sample('diffDOMUsage');
        await renderer(
          'document.querySelector(".bot-usage-button").click();document.getElementById("nsh-lab").replaceChildren();true',
        );
        await wait(650);
        sample('beforeWeb');
        await renderer(
          '(()=>{const f=document.createElement("iframe");f.sandbox="allow-scripts";f.width=850;f.height=650;f.srcdoc=' +
            JSON.stringify(dashboard) +
            ';document.getElementById("nsh-lab").append(f);return true})()',
        );
        await wait(1500);
        sample('iframe');
        await renderer('document.getElementById("nsh-lab").remove();true');
        await wait(1000);
        sample('after1s');
        await wait(4000);
        sample('after5s');
      }
    }
  } catch (error) {
    console.error(error);
    throw error;
  } finally {
    if (!record) console.error('Measurement incomplete');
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
      const observed = [...new Set([...processes.map((p) => p.pid), ...ids])];
      while (
        observed.some((pid) => {
          try {
            return (
              execFileSync('/bin/ps', ['-p', String(pid), '-o', 'pid='], {
                encoding: 'utf8',
              }).trim() === String(pid)
            );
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
    for (const kind of process.env.OLD_UI
      ? ['nsh']
      : i % 2
        ? ['electron', 'nsh']
        : ['nsh', 'electron']) {
      rmSync(box.data, { recursive: true });
      cpSync(box.root + '/seed', box.data, { recursive: true });
      await measure(box, kind);
    }
  });
