import assert from 'node:assert/strict';
import { setTimeout as wait } from 'node:timers/promises';
import { execFileSync } from 'node:child_process';
import { statSync, readdirSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { dirname, resolve } from 'node:path';
import { app } from './companion.mjs';
import { tree, cpu } from './electron.mjs';
import { electron, save, alone } from './s3-hosts.mjs';
import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { ledger } from './ledger.mjs';
const { UI, CORE, ELECTRON_APP, ELECTRON_DMG } = process.env;
const companion = resolve(dirname(UI), '../..');
function bytes(dir) {
  return readdirSync(dir, { withFileTypes: true }).reduce((total, p) => {
    const path = dir + '/' + p.name;
    return (
      total +
      (p.isDirectory() ? bytes(path) : p.isFile() ? statSync(path).size : 0)
    );
  }, 0);
}
function sizes(app, dmg) {
  const hash = (path) =>
    createHash('sha256').update(readFileSync(path)).digest('hex');
  assert.equal(hash(app + '/Contents/Resources/bin/peer-native'), hash(CORE));
  return {
    appBytes: bytes(app),
    dmgBytes: statSync(dmg).size,
    sha256: hash(dmg),
  };
}
const bundles = {
  electron: sizes(ELECTRON_APP, ELECTRON_DMG),
  companion: sizes(
    companion,
    dirname(companion) + '/Peer-Companion-0.1.0-rc.55-beta.1-arm64.dmg',
  ),
};
assert.equal(
  bundles.electron.sha256,
  '83ac95965ce88ec20daad838e93229ac9629e3fa0e9d8f3f07f5b6ea9b4de50e',
);
async function measure(box, kind, loaded, profiles) {
  const native = kind === 'companion';
  const result = { kind, loaded };
  const run = async (host) => {
    const { pid } = host;
    result.corePid = alone(box, pid);
    if (native) {
      const ready = host.events.find((e) => e.ready);
      assert.equal(host.events.find((e) => e.manifests).manifests, 48);
      result.windowVisible = ready.windowVisible;
      result.windowFocused = ready.windowFocused;
    }
    if (loaded) {
      if (native) {
        const initial = await host.state();
        assert(initial.directory.length >= 3 && initial.rows === 20);
        host.send('panel');
        await wait(700);
        assert(
          (await host.until((e) => e.work !== undefined, 'work-state')).work,
        );
        const usage = await host.until((e) => e.days === 21, 'usage');
        result.days = usage.days;
        assert.equal(
          (await host.until((e) => e.ledger, 'ledger-state')).ledger
            .apiActualByCurrency.CNY,
          87.5,
        );
        result.rows = initial.rows;
      } else {
        const ws = profiles[1].workspaceId;
        const page = await host.read(ws);
        result.rows = page.messages.length;
        assert(page.directory.length >= 3 && result.rows === 20);
        await host.renderer(
          `document.getElementById('bot-row-${ws}').click();true`,
        );
        await wait(900);
        await host.renderer(
          "document.querySelector('.bot-work-panel-toggle').click();true",
        );
        await wait(700);
        const work = await host.renderer(
          "document.querySelector('.bot-work-panel')?.innerText",
        );
        assert(work?.includes('原生对话体验'), work);
        await host.renderer(
          "document.querySelector('.bot-usage-button').click();true",
        );
        await wait(900);
        assert.equal(
          await host.renderer(
            "document.querySelector('.bot-usage-button').getAttribute('aria-expanded')",
          ),
          'true',
        );
        result.days = await host.renderer(
          "(async()=> (await window.peerAgent.usageGetDaily({range:'1m'})).days.length)()",
        );
        assert(result.days >= 21);
      }
    }
    await wait(loaded ? 1200 : 5000);
    result.processes = tree(pid);
    result.treeMiB = result.processes.reduce((a, p) => a + p.rssKiB / 1024, 0);
    if (!loaded) {
      const before = cpu(result.processes);
      const t = performance.now();
      await wait(10000);
      const after = cpu(result.processes);
      result.elapsedMs = performance.now() - t;
      result.idlePercent = Object.keys(before).reduce(
        (a, p) => a + ((after[p] - before[p]) * 100000) / result.elapsedMs,
        0,
      );
      assert(Number.isFinite(result.idlePercent));
    }
    alone(box, pid);
  };
  const timing = await (native ? app : electron)(box, run);
  return { ...result, ...timing };
}
const samples = [];
for (let i = 0; i < 3; i++) {
  const order = i % 2 ? ['electron', 'companion'] : ['companion', 'electron'];
  for (const loaded of [false, true])
    await isolated(async (box) => {
      const profiles = await seed(box, CORE, null, loaded);
      if (loaded) ledger(box);
      const copy = box.root + '/snapshot';
      execFileSync('/usr/bin/rsync', ['-a', box.data + '/', copy + '/']);
      for (const kind of order) {
        // Preserve the identity of the global workspace directory across restores.
        assert(
          box.data === box.root + '/data' &&
            box.root.startsWith('/tmp/peer-nsh-'),
        );
        execFileSync('/usr/bin/rsync', [
          '-ac',
          '--delete',
          copy + '/',
          box.data + '/',
        ]);
        const sample = await measure(box, kind, loaded, profiles);
        console.log(
          i + 1,
          kind,
          loaded,
          sample.readyMs,
          sample.treeMiB,
          sample.idlePercent,
          sample.exitMs,
        );
        samples.push({ round: i + 1, ...sample });
        save('bench-vs-electron', { bundles, samples });
      }
    });
}
