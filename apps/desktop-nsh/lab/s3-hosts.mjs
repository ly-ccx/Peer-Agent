// Exercise only the signed applications copied into the disposable lab.
import { once } from 'node:events';
import { setTimeout as wait } from 'node:timers/promises';
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import assert from 'node:assert/strict';
import { tree, inspector, requireElectron, check } from './electron.mjs';
import { metrics } from './companion.mjs';
const { O, ELECTRON_APP } = process.env;
export function save(name, data) {
  writeFileSync(
    O + '/s3-' + name + '.json',
    JSON.stringify({ ...metrics, ...data }, null, 2) + '\n',
  );
}
export const descriptor = (box) =>
  JSON.parse(readFileSync(box.data + '/core-daemon.json')).pid;
export function alone(box, ...roots) {
  const pid = descriptor(box);
  const cores = roots.flatMap(tree).filter((p) => p.name === 'peer-native');
  assert.deepEqual(
    cores.map((p) => p.pid),
    [pid],
  );
  return pid;
}
export async function gone(pids) {
  for (let i = 0; i < 80; i++) {
    const active = new Set(
      execFileSync('/bin/ps', ['-axo', 'pid='], { encoding: 'utf8' })
        .trim()
        .split(/\s+/)
        .map(Number),
    );
    if (!pids.some((p) => active.has(p))) return;
    await wait(50);
  }
  throw Error('process still present ' + pids);
}
export async function electron(box, run) {
  assert.match(ELECTRON_APP, /^\/(private\/)?tmp\//);
  const start = performance.now();
  const child = box.launch(
    ELECTRON_APP + '/Contents/MacOS/Peer Agent',
    [
      '--inspect=127.0.0.1:0',
      '--disable-error-dialogs',
      '--no-sandbox',
      '--proxy-server=http://127.0.0.1:1',
      '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
      '--user-data-dir=' + box.root + '/chromium',
      '--password-store=basic',
      '--disable-background-networking',
      '--disable-component-update',
      '--no-first-run',
    ],
    { PEER_CORE_DAEMON: '1' },
  );
  const done = once(child, 'exit');
  child.stdout.resume();
  let session,
    record,
    observed = [];
  try {
    session = await inspector(child);
    const { evaluate } = session;
    for (let n = 0; n < 400; n++) {
      if (
        await evaluate(
          "typeof process!=='undefined' && !!process.mainModule && typeof setImmediate==='function' && process.mainModule.require('electron').app?.isReady()",
        )
      )
        break;
      await wait(5);
    }
    const ready = await evaluate(check);
    const readyMs = performance.now() - start;
    assert(
      !ready.windowVisible && !ready.windowFocused && ready.manifests === 48,
    );
    assert(ready.userData.replace(/^\/private/, '').startsWith(box.root + '/'));
    const renderer = (script) =>
      evaluate(`(async()=>{
      const wins=${requireElectron}.BrowserWindow.getAllWindows();
      if(wins.some(w=>w.isVisible()||w.isFocused()))throw Error('unexpected visible window');
      return await wins.find(w=>w.__peerAgentMainWindow).webContents.executeJavaScript(${JSON.stringify(script)})
    })()`);
    const read = (ws) =>
      renderer(`(async()=>{
      const api=window.peerAgent;
      const {items}=await api.projectAgentList();
      const profiles=items.map(i=>i.profile??i);
      const p=profiles.find(p=>p.workspaceId===${JSON.stringify(ws)});
      const page=await api.projectAgentReadConversation({workspaceId:p.workspaceId,conversationId:p.agentConversationId,latest:true,limit:20,kinds:['user_input','agent_reply']});
      return {directory:profiles.map(p=>p.workspaceId),messages:page.messages.map(m=>({id:m.id,content:m.content}))};
    })()`);
    observed = tree(child.pid);
    record = {
      readyMs,
      pid: child.pid,
      windowVisible: ready.windowVisible,
      windowFocused: ready.windowFocused,
      corePid: alone(box, child.pid),
    };
    await run({ renderer, read, ...record });
    await renderer('true');
  } finally {
    observed.push(...tree(child.pid));
    const stop = performance.now();
    if (session) {
      await session.evaluate(
        `setImmediate(()=>${requireElectron}.app.quit());true`,
      );
      session.ws.close();
    } else child.stdin.end();
    assert.deepEqual(await done, [0, null]);
    await gone(observed.map((p) => p.pid));
    assert(!existsSync(box.data + '/core-daemon.json'));
    if (record) record.exitMs = performance.now() - stop;
  }
  return record;
}
