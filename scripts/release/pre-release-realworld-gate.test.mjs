import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { prepareCodexHome } from './pre-release-realworld-live.mjs';
import {
  finderEnvironment, finishReceipt, longMainStalls, newReceipt, parseOptions, processRows, recordCheck, rejectOverrides, releaseSized,
} from './pre-release-realworld-gate.mjs';

test('Finder env has exactly the five expected entries and no inherited runtime overrides', () => {
  assert.deepEqual(finderEnvironment('/tmp/isolated', '/tmp/isolated/tmp', 'tester'), {
    HOME: '/tmp/isolated', USER: 'tester', LOGNAME: 'tester', TMPDIR: '/tmp/isolated/tmp',
    PATH: '/usr/bin:/bin:/usr/sbin:/sbin',
  });
  for (const key of ['PEER_MOCK', 'PEER_MOCK_CORE', 'PEER_GATE_STUB', 'PEER_RUNTIME_FIXTURE',
    'PEER_CORE_BINARY_PATH', 'PEER_CREDENTIAL_HELPER_PATH', 'ELECTRON_RUN_AS_NODE', 'VITE_DEV_SERVER_URL']) {
    assert.throws(() => rejectOverrides({ [key]: '' }), new RegExp(key));
  }
  assert.doesNotThrow(() => rejectOverrides({ PEER_AGENT_HOME: '/some/path' }));
});

test('release-sized defaults are explicit and unsafe or ambiguous flags are rejected', () => {
  const options = parseOptions([]);
  assert.deepEqual(options.scale, { plans: 1800, conversations: 200, outlierMiB: 25, historyMiB: 25, coordinationMiB: 8 });
  assert.equal(options.idleSeconds, 60);
  assert.equal(releaseSized(options), true);
  assert.equal(releaseSized(parseOptions(['--outlier-mib', '20', '--history-mib', '20'])), true);
  assert.equal(releaseSized(parseOptions(['--outlier-mib', '19'])), false);
  assert.equal(releaseSized(parseOptions(['--conversations', '199'])), false);
  assert.equal(parseOptions(['--plans', '10', '--idle-seconds', '3']).scale.plans, 10);
  for (const args of [['--plans', '1'], ['--history-mib', '0'], ['--idle-seconds', '1.5'],
    ['--unknown'], ['--output', '--reuse'], ['--plans', '3', '--plans', '4']]) {
    assert.throws(() => parseOptions(args));
  }
});

test('one failed subcheck or a missing theme prevents a passing receipt', () => {
  const receipt = newReceipt(parseOptions([]));
  assert.equal(finishReceipt(receipt), false);
  const labels = { 1: 'Main event-loop and diagnostics', 5: 'authenticated production Codex turn',
    6: 'Core rejects a cross-engine model and live Codex uses its catalog', 8: 'running Codex Stop and managed process tree exit',
    10: 'graceful process exit and all six captures' };
  for (let id = 1; id <= 10; id++) {
    recordCheck(receipt, id, { label: labels[id] ?? 'fixture-free check', passed: true });
  }
  for (const id of [3, 4, 6]) recordCheck(receipt, id, { label: 'light', passed: true });
  assert.equal(finishReceipt(receipt), false);
  for (const id of [3, 4, 6]) recordCheck(receipt, id, { label: 'dark', passed: true });
  assert.equal(finishReceipt(receipt), true);
  recordCheck(receipt, 7, { label: 'dark follow-up', passed: false, error: 'enum leaked' });
  assert.equal(finishReceipt(receipt), false);
  assert.equal(receipt.passed, 9);
});

test('ps metrics parse elapsed CPU time, RSS and a bundle path containing spaces', () => {
  assert.deepEqual(processRows(' 222  111  222  6100  1:14.20 /tmp/Peer Agent.app/peer-native core --daemon\n'), [
    { pid: 222, ppid: 111, pgid: 222, rssKiB: 6100, cpuSeconds: 74.2, command: '/tmp/Peer Agent.app/peer-native core --daemon' },
  ]);
});

test('main diagnostics use the shipped slow timer and event-loop formats', () => {
  const lines = [
    '[event-loop] at=2026-12-06T01:01:01.111 windowMs=1000 max=151 mean=21',
    '[slow-timer] at=2026-12-06T01:01:01.111 ms=99 callback=allowed',
    '[slow-timer] at=2026-12-06T01:01:01.111 ms=100 callback=blocked',
    '[renderer-long-task] ms=999',
  ];
  assert.deepEqual(longMainStalls(lines.join('\n')), [{ ms: 151, line: lines[0] }, { ms: 100, line: lines[2] }]);
});

test('the explicit Codex login is copied into a private disposable directory', async t => {
  const root = await mkdtemp(join(tmpdir(), 'peer-gate-auth-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, 'source'), destination = join(root, 'copy');
  await mkdir(source);
  assert.equal(await prepareCodexHome(source, destination), null);
  await writeFile(join(source, 'auth.json'), 'synthetic unit-test marker');
  await writeFile(join(source, 'history.jsonl'), 'not part of the copy');
  assert.equal(await prepareCodexHome(source, destination), destination);
  assert.equal((await stat(destination)).mode & 0o777, 0o700);
  assert.equal((await stat(join(destination, 'auth.json'))).mode & 0o777, 0o600);
  await assert.rejects(stat(join(destination, 'history.jsonl')), { code: 'ENOENT' });
  await writeFile(join(destination, 'auth.json'), 'refreshed copy');
  assert.equal(await readFile(join(source, 'auth.json'), 'utf8'), 'synthetic unit-test marker');
});
