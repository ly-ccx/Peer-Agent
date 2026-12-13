import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
export function cpu(processes) {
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
export function tree(pid) {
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

export async function inspector(child) {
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

export const requireElectron = "process.mainModule.require('electron')";
export const check = `(async()=>{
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
