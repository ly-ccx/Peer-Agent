import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { setTimeout as wait } from 'node:timers/promises';
import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { app } from './companion.mjs';
import { save } from './s3-hosts.mjs';
import { tree } from './electron.mjs';

// launchd owns WebKit XPC processes. Report new system candidates separately,
// without claiming that all of them belong to this app or probing private APIs.
function webkit() {
  return execFileSync('/bin/ps', ['-axo', 'pid=,rss=,comm='], {
    encoding: 'utf8',
  })
    .trim()
    .split('\n')
    .filter((s) => /com\.apple\.WebKit\.(WebContent|Networking|GPU)/.test(s))
    .map((s) => {
      const [pid, rss] = s.trim().split(/\s+/);
      return { pid: +pid, rssKiB: +rss };
    });
}
await isolated(async (box) => {
  await seed(box, process.env.CORE);
  const baseline = new Set(webkit().map((p) => p.pid)),
    samples = [];
  await app(
    box,
    async (ui) => {
      const origin = performance.now();
      async function sample(phase, count) {
        const { webViews, windowFocused, windowVisible } = await ui.until(
          (e) => e.accessibility,
          'audit',
        );
        assert.equal(webViews, count);
        assert(!windowVisible && !windowFocused);
        const processes = tree(ui.pid);
        const treeMiB = processes.reduce((sum, p) => sum + p.rssKiB / 1024, 0);
        samples.push({
          phase,
          ms: performance.now() - origin,
          webViews,
          windowVisible,
          windowFocused,
          treeMiB,
          processes,
          newSystemWebKit: webkit().filter((p) => !baseline.has(p.pid)),
        });
      }
      await sample('chat', 0);
      await ui.until((e) => e.days === 21, 'usage');
      await sample('usage', 0);
      ui.send('esc');
      ui.send('settings');
      await wait(350);
      await sample('settings', 0);
      ui.send('panel');
      await wait(400);
      assert((await ui.until((e) => e.work !== undefined, 'work-state')).work);
      await sample('work', 0);
      ui.send('panel');
      for (let i = 1; i <= 3; i++) {
        await ui.until((e) => e.webMessage === 'Ready', 'web');
        await wait(650);
        await sample('open-' + i, 1);
        await ui.until((e) => e.line === 'web unmounted', 'home');
        await wait(650);
        await sample('closed-' + i, 0);
      }
      const t = performance.now();
      for (let sec = 0; sec <= 180; sec += 10) {
        await wait(Math.max(0, t + sec * 1000 - performance.now()));
        await sample('idle-' + sec, 0);
      }
      const idle = samples.filter((s) => s.phase.startsWith('idle-'));
      const elapsedMs = performance.now() - t;
      const deltaMiB = idle.at(-1).treeMiB - idle[0].treeMiB;
      assert(elapsedMs >= 180000 && deltaMiB < 32);
      save('webview-residency', { elapsedMs, deltaMiB, samples });
    },
    false,
    { web: true },
  );
});
