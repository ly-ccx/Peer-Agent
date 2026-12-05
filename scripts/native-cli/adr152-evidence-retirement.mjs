// Run against a candidate peer-native and an isolated pre-ADR-152 checkout.
// The predecessor checkout must have its JS dependencies and the
// peer-store durable-conformance example built with test-fixtures.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { accessSync, chmodSync, closeSync, constants, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, statSync, writeFileSync, writeSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

const [candidate, predecessor] = process.argv.slice(2);
assert.ok(candidate && predecessor, 'Supply the candidate peer-native path and predecessor checkout');
const legacyStore = path.resolve(predecessor, 'packages/runtime-node/src/goal-plan-store.mjs');
const { createGoalPlanStore } = await import(pathToFileURL(legacyStore));
const oldRust = path.resolve(predecessor, 'target/debug/examples/durable-conformance' + (process.platform === 'win32' ? '.exe' : ''));

function fixture() {
  const home = mkdtempSync(path.join(tmpdir(), 'peer-adr152-retirement-'));
  const dir = path.join(home, 'goal-plans');
  mkdirSync(dir);
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  return { home, dir, source: path.join(dir, 'evidence-index.jsonl'),
    archive: path.join(dir, 'evidence-index.adr152-retired.jsonl') };
}
const at = '2026-12-05T12:00:00.000Z';
function rustWrite(home) {
  const input = {
    op: 'evidence_register', id: 'call-rust', at,
    grant: { grantId: 'grant', toolCallId: 'call-rust', granted: true, duration: 'once', decidedAt: at },
    result: { toolCallId: 'call-rust', status: 'success', completedAt: at, outputPreview: {},
      evidence: { toolCallId: 'call-rust', evidenceId: 'ev', summary: 'legacy', artifactRefs: [] } },
  };
  const output = spawnSync(oldRust, { env: { ...process.env, PEER_NATIVE_CONFORMANCE_ROOT: home },
    input: JSON.stringify(input), encoding: 'utf8', timeout: 10000 });
  assert.equal(output.status, 0, output.stderr);
  return JSON.parse(output.stdout);
}
function nodeWrite(dir) {
  return createGoalPlanStore({ storeDir: dir }).recordEvidenceRefs({
    evidenceRef: 'tool-result://call-js', conversationId: 'conversation', planId: 'plan',
    streamId: 'stream', toolCallId: 'call-js', capabilityId: 'local.file.read', toolName: 'read_file', createdAt: at,
  });
}
const control = fixture();
assert.equal(rustWrite(control.home).ok, true);
assert.equal(nodeWrite(control.dir).length, 1);

const data = fixture();
const lines = 93146;
const fd = openSync(data.source, 'wx', 0o600);
const long = Buffer.from('X'.repeat(907) + '\n');
const short = Buffer.from('X'.repeat(906) + '\n');
try {
  for (let index = 0; index < lines; index++) writeSync(fd, index < 38228 ? long : short);
} finally {
  closeSync(fd);
}
const before = statSync(data.source);
const denyContentRead = process.platform !== 'win32' && process.getuid?.() !== 0;
if (denyContentRead) {
  chmodSync(data.source, 0o000);
  assert.throws(() => accessSync(data.source, constants.R_OK), { code: 'EACCES' });
}
async function boot() {
  const proc = spawn(path.resolve(candidate), ['core', '--daemon'], {
    env: { ...process.env, PEER_AGENT_HOME: data.home }, stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  proc.stderr.on('data', chunk => { stderr += chunk; });
  let timer;
  try {
    const ready = await Promise.race([once(proc.stdout, 'data'),
      once(proc, 'exit').then(([code]) => { throw new Error('Daemon exited before ready: ' + code + ' ' + stderr); }),
      new Promise((_, reject) => { timer = setTimeout(() => reject(new Error('Daemon ready timeout ' + stderr)), 10000); })]);
    assert.equal(JSON.parse(ready[0]).daemon, true, stderr);
    return proc;
  } catch (error) {
    if (proc.exitCode === null) proc.kill('SIGTERM');
    throw error;
  } finally {
    clearTimeout(timer);
  }
}
async function stop(proc) {
  const exit = once(proc, 'exit');
  proc.kill('SIGTERM');
  await exit;
}
const daemon = await boot();
try {
  assert.equal(existsSync(data.source), false);
  assert.equal(statSync(data.archive).ino, before.ino);
  assert.equal(statSync(data.archive).size, before.size);
  const rust = rustWrite(data.home);
  assert.deepEqual(rust, { ok: false, code: 'STORE_LOCK_BUSY' });
  let nodeFailure;
  assert.throws(() => nodeWrite(data.dir), error => {
    nodeFailure = error.code ?? error.message;
    return /busy|timed|lock/i.test(nodeFailure);
  });
  assert.equal(existsSync(data.source), false);
  assert.equal(statSync(data.archive).size, before.size);
  console.log(JSON.stringify({ lines, originalBytes: before.size, archiveInodePreserved: true,
    contentReadPreventedByPermissions: denyContentRead,
    archivedAdditionalBytes: 0, legacyRust: rust.code, legacyNode: nodeFailure, fixture: data.home }));
} finally {
  await stop(daemon);
}
const restarted = await boot();
try {
  assert.equal(JSON.parse(readFileSync(path.join(data.dir, 'evidence-index-retirement.json'), 'utf8')), 'archived');
  assert.equal(statSync(data.archive).ino, before.ino);
} finally {
  await stop(restarted);
}
