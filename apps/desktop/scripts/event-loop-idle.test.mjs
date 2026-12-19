import assert from 'node:assert/strict';
import test from 'node:test';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { setTimeout } from 'node:timers/promises';
import path from 'node:path';
import {
  createDiagnosticWriter,
  diagnosticLogPath,
  recordDiagnosticPhase,
  shouldReportEventLoop,
  watchEventLoop,
} from '../electron/main/slow-timer-probe.mjs';

// Keep the real idle windows in the serial suite. Concurrent test workers
// compete for CPU and can themselves trigger the event-loop stall detector.
test('the real event-loop monitor and idle watches write zero log lines in three sampling windows', async t => {
  const home = mkdtempSync(path.join(tmpdir(), 'peer-idle-timer-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const file = diagnosticLogPath(home, {});
  const write = createDiagnosticWriter({ file });
  const lines = [];
  const stop = await watchEventLoop(line => { lines.push(line); void write(line); });
  try {
    assert.equal(shouldReportEventLoop({ maxMs: 26, meanMs: 21 }), false);
    for (let index = 0; index < 3; index++) {
      recordDiagnosticPhase('watch.inventory', { ms: 0 });
      recordDiagnosticPhase('watch.sync', { ms: 0 });
      recordDiagnosticPhase('watch.reconcile', { ms: 0 });
      await setTimeout(1010);
    }
    assert.equal(lines.length, 0, JSON.stringify(lines));
    assert.equal(existsSync(file), false);
  } finally {
    stop();
  }
});
