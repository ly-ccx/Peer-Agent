import { once } from 'node:events';
import { createConnection } from 'node:net';
import { createInterface } from 'node:readline';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { setTimeout as wait } from 'node:timers/promises';
import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { app, saved } from './companion.mjs';
import { electron, alone, save, gone } from './s3-hosts.mjs';
const report = { cold: [] };
await isolated(async (box) => {
  await seed(box, process.env.CORE);
  let ws;
  report.electron = await electron(box, async (host) => {
    assert(!existsSync(saved(box)));
    await app(
      box,
      async (ui) => {
        const initial = await ui.state();
        ws = initial.snapshot;
        assert(initial.shared);
        assert.equal(alone(box, host.pid, ui.pid), host.corePid);
        const before = await host.read(ws);
        assert.deepEqual(initial.directory.sort(), before.directory.sort());
        assert.deepEqual(
          initial.messageIds,
          before.messages.map((m) => m.id),
        );
        const marker = '历史验收 ' + crypto.randomUUID();
        ui.send('draft ' + marker);
        const sent = await ui.until(
          (e) => e.rpc === 'project.bot.submitInput',
          'compose-submit',
        );
        assert(sent.ok);
        const start = performance.now();
        let page;
        for (let i = 0; i < 50; i++) {
          page = await host.read(ws);
          if (page.messages.some((m) => m.content === marker)) break;
          await wait(20);
        }
        assert(page.messages.some((m) => m.content === marker));
        const syncMs = performance.now() - start;
        await ui.until((e) => e.history === 2);
        const current = await ui.state();
        assert.deepEqual(
          current.messageIds,
          (await host.read(ws)).messages.map((m) => m.id),
        );
        report.attached = {
          pid: ui.pid,
          corePid: alone(box, host.pid, ui.pid),
          ownership: ui.events.find((e) => e.daemon).ownership,
          directory: before.directory,
          messageIds: current.messageIds,
          syncMs,
          ready: ui.events.find((e) => e.ready),
        };
      },
      false,
      { shared: true },
    );
    assert.equal(alone(box, host.pid), host.corePid);
    const state = readFileSync(saved(box), 'utf8');
    assert.equal(JSON.parse(state).lastActiveBotId, ws);
    report.afterDetach = await host.read(ws);
    assert.equal(report.afterDetach.messages.length, 2);
    assert.equal(readFileSync(saved(box), 'utf8'), state);
  });
  report.electronReaped = true;
});
for (let i = 0; i < 3; i++)
  await isolated(async (box) => {
    let record;
    await app(box, async (ui) => {
      const state = await ui.state();
      assert(!state.shared && state.directory.length);
      assert((await ui.until((e) => e.rpc === 'core.ping', 'ping')).ok);
      record = {
        pid: ui.pid,
        corePid: alone(box, ui.pid),
        ready: ui.events.find((e) => e.ready),
        ownership: ui.events.find((e) => e.daemon).ownership,
      };
    });
    await gone([record.pid, record.corePid]);
    assert(!existsSync(box.data + '/core-daemon.json'));
    report.cold.push({ ...record, reaped: true });
  });

// A fast close must not strand a daemon between spawn and initialize.
await isolated(async (box) => {
  const child = box.launch(process.env.UI, [], { PEER_CORE_DAEMON: '1' });
  const done = once(child, 'exit');
  child.stdin.end('quit\n');
  const lines = [];
  for await (const line of createInterface({ input: child.stdout }))
    if (line.startsWith('{')) lines.push(JSON.parse(line));
  assert.deepEqual(await done, [0, null]);
  const core = lines.find((e) => e.ownership === 'owned_spawned');
  assert(
    core && lines.some((e) => e.rpc === 'core.initialize' && e.ok),
    JSON.stringify(lines),
  );
  await gone([child.pid, core.corePid]);
  assert(!existsSync(box.data + '/core-daemon.json'));
  report.earlyClose = { ...core, reaped: true };
});
// Keep an independent authenticated client open while the owner exits.
await isolated(async (box) => {
  let call, socket, corePid;
  try {
    await app(
      box,
      async (ui) => {
        const d = JSON.parse(readFileSync(box.data + '/core-daemon.json'));
        corePid = alone(box, ui.pid);
        assert.equal(d.pid, corePid);
        socket = createConnection(d.endpoint);
        socket.setTimeout(12000, () => socket.destroy());
        const lines = createInterface({ input: socket })[
          Symbol.asyncIterator
        ]();
        let id = 0;
        call = async (method, params = {}) => {
          socket.write(
            JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n',
          );
          for (;;) {
            const frame = JSON.parse((await lines.next()).value);
            if (frame.id !== id) continue;
            assert(!frame.error);
            return frame.result;
          }
        };
        const init = await call('core.initialize', {
          authToken: d.authToken,
          protocolVersion: 1,
          client: { name: 's3-peer', version: '1' },
        });
        assert.equal(init.pid, corePid);
      },
      false,
      { retained: true },
    );
    const ping = await call('core.ping');
    assert(ping.ok);
    report.external = { corePid, ping };
  } finally {
    if (call) await call('core.shutdown', { shutdownIfLast: true });
    socket?.destroy();
    if (corePid) await gone([corePid]);
  }
});
save('coexistence', report);
