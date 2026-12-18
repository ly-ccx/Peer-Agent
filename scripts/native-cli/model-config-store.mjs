// Cross-language Node <-> Rust `peer-store` directory-lock and `ModelConfigStore`
// conformance contract (synthetic data only; zero legacy JS llm-providers.json store).
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { hostname, tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { execFileSync, spawn } from 'node:child_process';
import { withRecoverableDirectoryLock } from '../../apps/desktop/electron/main/host-runtime/directory-lock.mjs';

const root = mkdtempSync(join(tmpdir(), 'peer-model-config-interop-'));
const locksOnly = process.argv.includes('--locks-only');
const binary = resolve('target/debug/examples/model-config-conformance' + (process.platform === 'win32' ? '.exe' : ''));
const file = join(root, 'llm-providers.json');
const ownerFile = join(`${file}.lock`, 'owner.json');
const lockModule = new URL('../../apps/desktop/electron/main/host-runtime/directory-lock.mjs', import.meta.url).href;
const readOwner = () => JSON.parse(readFileSync(ownerFile, 'utf8'));
const assertLockRemoved = () => assert.deepEqual(readdirSync(root), ['llm-providers.json']);
const read = () => JSON.parse(execFileSync(binary, [root, 'read'], { encoding: 'utf8' }));
let checks = 0;

function child(command, args) {
  const proc = spawn(command, args, { stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (b) => { stdout += b; });
  proc.stderr.on('data', (b) => { stderr += b; });
  return {
    process: proc,
    result: new Promise((resolvePromise, rejectPromise) => {
      proc.on('error', rejectPromise);
      proc.on('close', (code) => (
        code === 0 ? resolvePromise(stdout) : rejectPromise(new Error(`${command}: ${code}: ${stderr}`))
      ));
    }),
  };
}

const children = [];
try {
  if (!locksOnly) {
    const empty = read();
    assert.equal(typeof empty.revision, 'string');
    assert.ok(empty.revision.length > 0);
    checks += 1;
  }

  writeFileSync(file, JSON.stringify({ version: 2, channels: [], models: [], future: { preserve: ['original'] } }));
  if (!locksOnly) {
    const seeded = read();
    assert.deepEqual(seeded.value.future, { preserve: ['original'] });
    checks += 1;
  }

  // 1. JS process abandons directory lock -> Rust `peer-store` recovers and removes it.
  const abandonedJs = child(process.execPath, ['--input-type=module', '-e', `
    import { withRecoverableDirectoryLock } from ${JSON.stringify(lockModule)};
    withRecoverableDirectoryLock(${JSON.stringify(file)}, () => process.exit(0));
  `]);
  children.push(abandonedJs);
  await abandonedJs.result;
  assert.equal(readOwner().pid, abandonedJs.process.pid);
  execFileSync(binary, [root, 'acquire']);
  assertLockRemoved();
  checks += 2;

  // 2. Rust process abandons directory lock -> JS `directory-lock.mjs` recovers and removes it.
  const abandonedRust = child(binary, [root, 'abandon-lock']);
  children.push(abandonedRust);
  await abandonedRust.result;
  assert.equal(readOwner().pid, abandonedRust.process.pid);
  assert.equal(readOwner().host, hostname());
  withRecoverableDirectoryLock(file, () => assert.equal(readOwner().pid, process.pid), { timeoutMs: 0 });
  assertLockRemoved();
  checks += 4;

  // 3. Active JS directory lock blocks concurrent Rust `ModelConfigStore::begin` with LockBusy.
  withRecoverableDirectoryLock(file, () => execFileSync(binary, [root, 'expect-busy']));
  checks += 1;

  if (!locksOnly) {
    await concurrentRustWritesAndLockHandover();
  }

  console.log(JSON.stringify({
    modelConfigCrossLanguageChecks: checks,
    rustConcurrentMutations: locksOnly ? 0 : 31,
    locksOnly,
    personalData: false,
  }));
} finally {
  for (const c of children) {
    if (c.process.exitCode === null && c.process.signalCode === null) c.process.kill('SIGTERM');
  }
  await Promise.allSettled(children.map((c) => c.result));
  rmSync(root, { recursive: true, force: true });
}

async function concurrentRustWritesAndLockHandover() {
  // Two concurrent Rust `ModelConfigStore` writers serialize via the shared directory lock
  // while preserving unknown `future` fields, then a Rust writer waits on an active JS lock.
  const writerA = child(binary, [root, 'increment', '20']);
  const writerB = child(binary, [root, 'increment', '10']);
  children.push(writerA, writerB);
  await Promise.all([writerA.result, writerB.result]);

  const afterConcurrent = read();
  assert.equal(afterConcurrent.value.nativeCounter, 30);
  assert.deepEqual(afterConcurrent.value.future, { preserve: ['original'] });
  checks += 2;

  withRecoverableDirectoryLock(file, () => {
    const blocked = spawn(binary, [root, 'increment', '1'], { stdio: ['ignore', 'pipe', 'pipe'] });
    children.push({
      process: blocked,
      result: new Promise((resolvePromise, rejectPromise) => {
        blocked.on('error', rejectPromise);
        blocked.on('close', (code) => (
          code === 0 ? resolvePromise() : rejectPromise(new Error(`Rust waiter failed: ${code}`))
        ));
      }),
    });
  });
  await children.at(-1).result;
  const finalSnap = read();
  assert.equal(finalSnap.value.nativeCounter, 31);
  assert.deepEqual(finalSnap.value.future, { preserve: ['original'] });
  assertLockRemoved();
  checks += 3;
}
