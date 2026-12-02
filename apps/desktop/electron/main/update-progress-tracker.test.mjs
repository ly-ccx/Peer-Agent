import assert from 'node:assert/strict';
import test from 'node:test';
import { createUpdateProgressTracker, resolveUpdatePackageSize } from './update-progress-tracker.mjs';

const MB = 1024 * 1024;

function fixture(packageSize) {
  let clock = 0;
  let sequence = 0;
  const timers = new Map();
  const events = [];
  const tracker = createUpdateProgressTracker(packageSize, event => events.push([clock, event]), {
    now: () => clock,
    schedule: (callback, delay) => {
      const id = ++sequence;
      timers.set(id, { time: clock + delay, callback });
      return id;
    },
    cancel: id => timers.delete(id),
  });
  tracker.start();
  return {
    tracker,
    events,
    advance(to) {
      for (;;) {
        const next = [...timers].sort((a, b) => a[1].time - b[1].time)[0];
        if (!next || next[1].time > to) break;
        timers.delete(next[0]);
        clock = next[1].time;
        next[1].callback();
      }
      clock = to;
    },
    observe(transferred, total, bytesPerSecond) {
      tracker.observe({ transferred, total, bytesPerSecond });
    },
  };
}

test('size selection prefers the current platform and architecture, then a valid file', () => {
  const info = { files: [
    { url: 'peer-arm64.dmg', size: 12 },
    { url: 'peer-x64.zip', size: 70 },
    { url: 'peer-arm64.zip?mirror=1', size: 72 },
    { url: 'peer.exe', size: 22 },
    { url: 'peer.AppImage', size: 92 },
    { url: 'peer.zip', size: -2 },
  ] };
  assert.equal(resolveUpdatePackageSize(info, 'darwin', 'arm64'), 72);
  assert.equal(resolveUpdatePackageSize(info, 'darwin', 'x64'), 70);
  assert.equal(resolveUpdatePackageSize(info, 'win32', 'x64'), 22);
  assert.equal(resolveUpdatePackageSize(info, 'linux', 'x64'), 92);
  assert.equal(resolveUpdatePackageSize(info, 'freebsd', 'x64'), 12);
  assert.equal(resolveUpdatePackageSize({ files: [{ size: 1.5 }] }), undefined);
});

test('publishes connecting and first bytes immediately, then coalesces intermediate samples', () => {
  const transfer = fixture(1000);
  assert.deepEqual(transfer.events[0][1], {
    percent: 0, transferredBytes: 0, totalBytes: 1000, packageSizeBytes: 1000,
    bytesPerSecond: undefined, downloadStage: 'connecting', isFallbackFull: false,
  });
  transfer.advance(25);
  transfer.observe(183, 999, 25_000);
  assert.deepEqual(transfer.events.map(([time, event]) => [time, event.percent]), [[0, 0], [25, 18.3]]);
  transfer.advance(80);
  transfer.observe(240, 999);
  transfer.advance(140);
  transfer.observe(320, 999);
  transfer.advance(150);
  transfer.observe(220, 999);
  assert.equal(transfer.events.length, 2);
  transfer.advance(205);
  assert.equal(transfer.events[2][0], 205);
  assert.equal(transfer.events[2][1].transferredBytes, 320);
  assert.equal(transfer.events[2][1].percent, 32);
});

test('aggregates the 250ms rate window, smooths a burst and expires without SDK callbacks', () => {
  const transfer = fixture(100 * MB);
  transfer.advance(50);
  transfer.observe(200, 100 * MB, 1000);
  transfer.advance(249);
  transfer.observe(400, 100 * MB, 100_000);
  assert.equal(transfer.tracker.progress.bytesPerSecond, 1000);
  transfer.advance(250);
  transfer.observe(500, 100 * MB);
  assert.equal(transfer.tracker.progress.bytesPerSecond, 1280);
  transfer.advance(500);
  transfer.observe(2500, 100 * MB);
  assert.ok(Math.abs(transfer.tracker.progress.bytesPerSecond - 3161.6) < 1e-9);
  transfer.advance(4499);
  assert.ok(Math.abs(transfer.tracker.progress.bytesPerSecond - 3161.6) < 1e-9);
  transfer.advance(4501);
  assert.equal(transfer.tracker.progress.bytesPerSecond, undefined);
  assert.equal(transfer.events.at(-1)[1].bytesPerSecond, undefined);
});

test('resets on differential fallback and transitions immediately into verification', () => {
  const complete = Math.round(126.4 * MB);
  const transfer = fixture(complete);
  transfer.advance(20);
  transfer.observe(14 * MB, 28 * MB, 6 * MB);
  transfer.advance(35);
  transfer.observe(MB, complete, 2 * MB);
  let [time, sample] = transfer.events.at(-1);
  assert.equal(time, 35);
  assert.equal(sample.transferredBytes, MB);
  assert.equal(sample.totalBytes, complete);
  assert.equal(sample.percent, 0.8);
  assert.equal(sample.isFallbackFull, true);
  assert.equal(sample.bytesPerSecond, 2 * MB);
  transfer.advance(60);
  transfer.observe(28 * MB, 28 * MB);
  assert.equal(transfer.tracker.progress.downloadStage, 'downloading');
  transfer.advance(70);
  transfer.observe(complete * 0.9996, complete);
  [time, sample] = transfer.events.at(-1);
  assert.equal(time, 70);
  assert.equal(sample.percent, 100);
  assert.equal(sample.transferredBytes, complete);
  assert.equal(sample.downloadStage, 'verifying');
  assert.equal(sample.bytesPerSecond, undefined);
});

test('a faster full download still replaces the differential attempt before or during verification', () => {
  for (const previousBytes of [500_000, 1_000_000]) {
    const transfer = fixture(100_000_000);
    transfer.advance(25);
    transfer.observe(previousBytes, 1_000_000, 100_000);
    assert.equal(transfer.tracker.progress.downloadStage, previousBytes === 1_000_000 ? 'verifying' : 'downloading');

    transfer.advance(60);
    transfer.observe(2_000_000, 100_000_000, 2_000_000);
    const [time, sample] = transfer.events.at(-1);
    assert.equal(time, 60);
    assert.equal(sample.isFallbackFull, true);
    assert.equal(sample.downloadStage, 'downloading');
    assert.equal(sample.percent, 2);
    assert.equal(sample.transferredBytes, 2_000_000);
    assert.equal(sample.totalBytes, 100_000_000);
    assert.equal(sample.bytesPerSecond, 2_000_000);
  }
});

test('missing transfer total exposes downloaded bytes without using the estimate as a denominator', () => {
  const transfer = fixture(100 * MB);
  transfer.advance(100);
  transfer.tracker.observe({ transferred: 44 * MB, percent: 87.3, total: 0 });
  const sample = transfer.events.at(-1)[1];
  assert.equal(sample.totalBytes, undefined);
  assert.equal(sample.packageSizeBytes, 100 * MB);
  assert.equal(sample.transferredBytes, 44 * MB);
  assert.equal(sample.percent, 0);
  assert.equal(sample.downloadStage, 'downloading');
  transfer.tracker.stop();
  transfer.advance(5000);
  assert.equal(transfer.events.length, 2);
});
