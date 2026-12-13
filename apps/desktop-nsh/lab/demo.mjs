import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { once } from 'node:events';
import { setTimeout as wait } from 'node:timers/promises';
import { copyFileSync, mkdirSync } from 'node:fs';
import { createInterface } from 'node:readline';
import assert from 'node:assert/strict';

const [ui, core, out] = process.argv.slice(2);
assert.ok(
  ui && core && out,
  'usage: node lab/demo.mjs UI CORE OUTPUT_DIR|--interactive',
);
const interactive = out === '--interactive';
if (!interactive) mkdirSync(out, { recursive: true });
await isolated(async (box) => {
  await seed(box, core);
  const child = box.launch(ui, interactive ? ['--interactive'] : ['--lab', '--real-core'], {
    PEER_NATIVE: core,
  });
  child.stderr.pipe(process.stderr);
  const done = once(child, 'exit');
  const log = [];
  createInterface({ input: child.stdout }).on('line', (line) => {
    console.log(line);
    if (line.startsWith('{')) log.push(JSON.parse(line));
  });
  if (interactive) {
    await done;
    return;
  }
  async function until(what, test) {
    for (let n = 0; n < 400; n++) {
      if (log.some(test)) return;
      if (child.exitCode !== null || child.signalCode) break;
      await wait(20);
    }
    throw Error('Missing ' + what);
  }
  const send = (cmd) => child.stdin.write(cmd + '\n');
  async function shot(name) {
    await wait(450);
    send(name);
    await until(name, (m) => m.shot === name);
    copyFileSync(box.root + '/' + name + '.png', out + '/' + name + '.png');
  }
  try {
    await until('ready', (m) => m.ready);
    assert.ok(
      log.some(
        (m) =>
          m.ready && !m.windowVisible && !m.windowFocused && m.trafficLights,
      ),
    );
    send('chat');
    await until('partial', (m) => m.stream > 14);
    await shot('streaming');
    await until('reply', (m) => m.history === 2);
    await shot('paper');
    send('theme');
    await shot('obsidian');
    send('panel');
    await wait(150);
    send('review');
    await until('approval', (m) => m.approval);
    await shot('obsidian-matter');
    send('theme');
    await shot('paper-matter');
    send('reject');
    await until(
      'decision',
      (m) => m.rpc === 'project.bot.decideApproval' && m.ok,
    );
    await until('final reply', (m) => m.history === 4);
    send('stale');
    await until(
      'stale rejection',
      (m) => m.rpc === 'project.bot.actHandoffCard' && !m.ok,
    );
    for (const cmd of [
      'mark',
      'compose-submit',
      'commit',
      'shift',
      'inspect',
      'enter',
    ]) {
      send(cmd);
      await wait(140);
    }
    await until('IME submission', (m) => m.history === 6);
    assert.ok(log.some((m) => m.ime === 'mark' && m.marked));
    assert.ok(log.some((m) => m.ime === 'shift' && m.text === '你好\n'));
    assert.equal(
      log.filter((m) => m.rpc === 'project.bot.submitInput').length,
      3,
    );
    send('drop');
    await until('image reply', (m) => m.history === 8);
    assert.ok(box.receivedImage());
    send('list');
    await wait(300);
    send('end');
    await shot('end-list');
    send('back');
    await shot('stress');
    assert.ok(log.some((m) => m.offset === 401 * 38));
    assert.ok(log.some((m) => m.offset > 379000));
    assert.ok(log.filter((m) => m.stream).length > 5);
  } finally {
    if (child.exitCode === null && !child.signalCode) send('quit');
    assert.deepEqual(await done, [0, null]);
  }
});
