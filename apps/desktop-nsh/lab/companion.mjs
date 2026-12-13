// Round-trip the isolated Core, never the owner's daemon or a live model.
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { setTimeout as wait } from 'node:timers/promises';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, readFileSync } from 'node:fs';
import assert from 'node:assert/strict';

const { UI, CORE, O } = process.env;
const sha = (path) =>
  createHash('sha256').update(readFileSync(path)).digest('hex');
export const metrics = {
  head: execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim(),
  coreSHA256: sha(CORE),
  uiSHA256: sha(UI),
  shots: [],
};
export const saved = (box) => box.data + '/nsh-companion-state.v1.json';
const hidden = (row) => {
  assert.equal(row.windowVisible, false);
  assert.equal(row.windowFocused, false);
};
export async function app(
  box,
  fn,
  lose = false,
  { shared = false, web = false, retained = false } = {},
) {
  const startTime = performance.now();
  const child = box.launch(
    UI,
    lose
      ? ['--lab', '--real-core', '--lose-receipt']
      : web
        ? ['--lab', '--real-core']
        : [],
    {
      ...(UI.includes('.app/Contents/') ? {} : { PEER_NATIVE: CORE }),
      PEER_CORE_DAEMON: '1',
    },
  );
  child.stderr?.pipe(process.stderr);
  const done = once(child, 'exit'),
    events = [];
  createInterface({ input: child.stdout }).on('line', (line) => {
    if (process.env.DEBUG) console.log(line);
    const entry = line.startsWith('{') ? JSON.parse(line) : { line };
    if (entry.ready) entry.readyMs = performance.now() - startTime;
    events.push(entry);
  });
  const send = (cmd) => child.stdin.write(cmd + '\n');
  async function until(test, cmd, start = cmd ? events.length : 0) {
    if (cmd) send(cmd);
    for (let i = 0; i < 1000 && child.exitCode === null; i++) {
      const found = events.slice(start).find(test);
      if (found) return found;
      await wait(10);
    }
    throw Error('missing ' + test + ' ' + JSON.stringify(events.slice(-6)));
  }
  const state = async () => {
    await wait(250);
    return until((e) => e.snapshot, 'state');
  };
  const shot = async (name) => {
    await wait(400);
    const capture = await until(
      (e) => e.shot === 'shot-' + name,
      'shot-' + name,
    );
    hidden(capture);
    assert.deepEqual([capture.width, capture.height], [2560, 1720]);
    copyFileSync(box.root + '/shot-' + name + '.png', O + '/' + name + '.png');
    metrics.shots.push(capture);
  };
  let stop;
  try {
    hidden(await until((e) => e.ready));
    await until((e) => e.probes > 0);
    await wait(200);
    const lease = events.find((e) => e.corePid);
    assert.equal(lease.ownership, shared ? 'attached_shared' : 'owned_spawned');
    await fn({ send, until, events, shot, state, pid: child.pid });
    hidden(await until((e) => e.windowVisible === false, 'stats'));
  } finally {
    stop = performance.now();
    if (child.exitCode === null && !child.signalCode) child.stdin.end('quit\n');
    assert.deepEqual(await done, [0, null]);
  }
  for (const e of events.filter((e) => e.corePid)) {
    assert.equal(
      execFileSync('/bin/ps', ['-axo', 'pid='], { encoding: 'utf8' })
        .trim()
        .split(/\s+/)
        .includes(String(e.corePid)),
      shared || retained,
    );
  }
  return {
    readyMs: events.find((e) => e.ready).readyMs,
    exitMs: performance.now() - stop,
  };
}
