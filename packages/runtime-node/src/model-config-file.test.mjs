import test from 'node:test';
import assert from 'node:assert/strict';
import fs, { mkdtempSync, readdirSync, readFileSync, writeFileSync, rmSync, mkdirSync, renameSync, existsSync,
  closeSync, openSync, symlinkSync, statSync, rmdirSync, unlinkSync, utimesSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { syncBuiltinESMExports } from 'node:module';
import { hostname, tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { readModelConfigFile, reclaimEmptyLegacyModelConfigLock, replaceModelConfigFile, withModelConfigLock } from './model-config-file.mjs';

function fixture(action) {
  const root = mkdtempSync(path.join(tmpdir(), 'peer-model-config-file-'));
  try { return action(path.join(root, 'llm-providers.json'), root); }
  finally { rmSync(root, { recursive: true, force: true }); }
}
test('conditional config replacement preserves unknowns, rejects stale snapshots and admits a later change', () => fixture(file => {
  const original = readModelConfigFile(file);
  const value = { ...original.value, future: { keep: ['yes'] } };
  const saved = replaceModelConfigFile(file, original.revision, value);
  assert.deepEqual(saved.value.future, value.future);
  assert.throws(() => replaceModelConfigFile(file, original.revision, original.value), /model_config_changed/);
  assert.equal(statSync(file).mode & 0o777, 0o600);
  const next = replaceModelConfigFile(file, saved.revision, { ...saved.value, later: true });
  assert.equal(next.value.later, true);
}));
test('a byte-identical replacement preserves file identity after checking CAS', () => fixture(file => {
  const missing = readModelConfigFile(file);
  const saved = replaceModelConfigFile(file, missing.revision, missing.value);
  const before = statSync(file, { bigint: true });
  assert.throws(() => replaceModelConfigFile(file, missing.revision, saved.value), /model_config_changed/);
  assert.deepEqual(replaceModelConfigFile(file, saved.revision, saved.value), saved);
  const after = statSync(file, { bigint: true });
  assert.equal(after.ino, before.ino);
  assert.equal(after.mtimeNs, before.mtimeNs);
  assert.equal(readModelConfigFile(file).revision, saved.revision);
}));
test('corruption, unknown versions, size/depth/node limits and symlinks cannot become empty configuration', () => fixture((file, root) => {
  for (const raw of ['{broken', '\uFEFF{"version":2,"channels":[],"models":[]}', '{"version":99,"channels":[],"models":[]}', '[]'.repeat(600000),
    `{"version":2,"channels":[],"models":[],${'"duplicate":0,'.repeat(16400)}"tail":0}`,
    JSON.stringify({ version: 2, channels: Array.from({length: 17000}, () => ({})), models: [] })]) {
    writeFileSync(file, raw);
    assert.throws(() => readModelConfigFile(file), /model_config_/);
    assert.equal(readFileSync(file, 'utf8'), raw);
  }
  writeFileSync(file, `{"version":2,"channels":[],"models":[],"deep":${'['.repeat(40)}0${']'.repeat(40)}}`);
  assert.throws(() => readModelConfigFile(file), /model_config_limit/);
  rmSync(file); const target = path.join(root, 'target'); writeFileSync(target, '{}'); symlinkSync(target, file);
  assert.throws(() => readModelConfigFile(file), /model_config_/);
  assert.equal(readFileSync(target, 'utf8'), '{}');
}));
test('nested ownership uses one lock; independent writers wait or reject and later acquire', () => fixture(file => {
  const script = `import {withModelConfigLock} from ${JSON.stringify(import.meta.resolve('./model-config-file.mjs'))};withModelConfigLock(${JSON.stringify(file)},()=>{}, {timeoutMs:0});`;
  const env={...process.env};delete env.NODE_TEST_CONTEXT;
  withModelConfigLock(file, () => {
    withModelConfigLock(file, () => assert.ok(existsSync(`${file}.lock`)));
    const child = spawnSync(process.execPath, ['--input-type=module', '-e', script], {env,encoding:'utf8',timeout:5000});
    assert.equal(child.error, undefined); assert.notEqual(child.status, 0); assert.match(child.stderr, /model_config_lock_busy/);
  });
  assert.equal(spawnSync(process.execPath, ['--input-type=module', '-e', script], {env,timeout:5000}).status, 0);
}));
test('replacement lock owner is preserved and a verified subsequent owner can proceed', () => fixture((file, root) => {
  const lock = `${file}.lock`, displaced = path.join(root, 'displaced');
  assert.throws(() => withModelConfigLock(file, () => { renameSync(lock, displaced); mkdirSync(lock); }), /model_config_lock_changed/);
  assert.ok(existsSync(displaced)); assert.ok(existsSync(lock));
  assert.equal(JSON.parse(readFileSync(path.join(displaced, 'owner.json'))).pid, process.pid);
  unlinkSync(path.join(displaced, 'owner.json'));
  rmdirSync(displaced);
  rmdirSync(lock);
  withModelConfigLock(file, () => {});
}));

test('a lost owner after rename reports commit unknown and actual state reconciles without rolling back', () => fixture((file, root) => {
  const before=readModelConfigFile(file), displaced=path.join(root,'old-lock');
  assert.throws(()=>withModelConfigLock(file,()=>{
    replaceModelConfigFile(file,before.revision,{...before.value,committed:true});
    renameSync(`${file}.lock`,displaced);mkdirSync(`${file}.lock`);
  }),/model_config_commit_unknown/);
  assert.equal(readModelConfigFile(file).value.committed,true);
  assert.ok(existsSync(`${file}.lock`));
  unlinkSync(path.join(displaced, 'owner.json'));
  rmdirSync(displaced);
  rmdirSync(`${file}.lock`);
  const current=readModelConfigFile(file);
  replaceModelConfigFile(file,current.revision,{...current.value,next:true});
  assert.equal(readModelConfigFile(file).value.next,true);
}));

function exitedPid() {
  const child = spawnSync(process.execPath, ['-e', ''], { timeout: 5000 });
  assert.equal(child.status, 0, child.error?.message);
  assert.throws(() => process.kill(child.pid, 0), { code: 'ESRCH' });
  return child.pid;
}

function ownerFor(pid, host = hostname()) {
  return { version: 1, pid, host, createdAtMs: Date.now(), nonce: randomUUID() };
}

test('recovers a real departed local owner and publishes a private replacement', () => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const stale = ownerFor(exitedPid());
  mkdirSync(lock);
  writeFileSync(ownerFile, JSON.stringify(stale));

  withModelConfigLock(file, () => {
    const current = JSON.parse(readFileSync(ownerFile));
    assert.equal(current.version, 1);
    assert.equal(current.pid, process.pid);
    assert.equal(current.host, hostname());
    assert.notEqual(current.nonce, stale.nonce);
    if (process.platform !== 'win32') {
      assert.equal(statSync(ownerFile).mode & 0o777, 0o600);
      assert.equal(statSync(lock).mode & 0o777, 0o700);
    }
  }, { timeoutMs: 0 });
  assert.deepEqual(readdirSync(root), []);
}));

test('preserves live, permission-denied, foreign and unidentified lock owners', t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const dead = exitedPid();
  process.kill(process.ppid, 0);
  const protect = raw => {
    writeFileSync(ownerFile, raw);
    assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 20 }), /model_config_lock_busy/);
    assert.equal(readFileSync(ownerFile, 'utf8'), raw);
    assert.equal(reclaimEmptyLegacyModelConfigLock(file), false);
  };
  mkdirSync(lock);
  protect(JSON.stringify(ownerFor(process.ppid)));
  protect(JSON.stringify(ownerFor(process.pid)));
  protect(JSON.stringify(ownerFor(dead, 'different-fixture-host.invalid')));
  protect(JSON.stringify({ ...ownerFor(dead), extra: true }));
  protect(`{"pid":${process.pid},${JSON.stringify(ownerFor(dead)).slice(1)}`);
  protect(JSON.stringify(ownerFor(dead)).replace('"version":1', '"version":1.0'));
  protect('x'.repeat(1025));
  const probe = t.mock.method(process, 'kill', () => { throw Object.assign(Error(), { code: 'EPERM' }); });
  protect(JSON.stringify(ownerFor(dead)));
  assert.ok(probe.mock.callCount() > 0);
  probe.mock.restore();

  const unknown = path.join(lock, 'unknown');
  writeFileSync(unknown, 'preserve me');
  protect(JSON.stringify(ownerFor(dead)));
  assert.equal(readFileSync(unknown, 'utf8'), 'preserve me');
  assert.deepEqual(readdirSync(root), ['llm-providers.json.lock']);
}));

test('bare locks stay busy at any age until explicit offline reclamation', () => fixture((file, root) => {
  const lock = `${file}.lock`;
  mkdirSync(lock);
  assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 0 }), /model_config_lock_busy/);
  const old = new Date(Date.now() - 24 * 60 * 60 * 1000);
  utimesSync(lock, old, old);
  assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 20 }), /model_config_lock_busy/);
  assert.ok(existsSync(lock));
  assert.equal(reclaimEmptyLegacyModelConfigLock(file), true);
  assert.equal(reclaimEmptyLegacyModelConfigLock(file), false);
  withModelConfigLock(file, () => {});
  assert.deepEqual(readdirSync(root), []);
}));

test('a preexisting generation quarantine is preserved', () => fixture(file => {
  const lock = `${file}.lock`;
  const owner = ownerFor(exitedPid());
  const raw = JSON.stringify(owner);
  const ownerFile = path.join(lock, 'owner.json');
  const quarantine = `${lock}.reclaim.${owner.nonce}`;
  mkdirSync(lock);
  mkdirSync(quarantine);
  writeFileSync(ownerFile, raw);

  assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 20 }), /model_config_lock_busy/);
  assert.ok(existsSync(quarantine));
  assert.equal(readFileSync(ownerFile, 'utf8'), raw);
}));

test('quarantine reservation elects one reclaimer before either can rename', t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const stale = ownerFor(exitedPid());
  mkdirSync(lock);
  writeFileSync(ownerFile, JSON.stringify(stale));

  const rename = renameSync;
  let moves = 0;
  const intercepted = t.mock.method(fs, 'renameSync', (from, to) => {
    if (path.basename(from) === 'llm-providers.json.lock') {
      assert.equal(++moves, 1);
      assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 0 }), /model_config_lock_busy/);
      assert.equal(JSON.parse(readFileSync(ownerFile)).nonce, stale.nonce);
    }
    return rename(from, to);
  });
  syncBuiltinESMExports();
  try {
    withModelConfigLock(file, () => assert.equal(JSON.parse(readFileSync(ownerFile)).pid, process.pid), { timeoutMs: 0 });
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.equal(moves, 1);
  assert.deepEqual(readdirSync(root), []);
}));

test('quarantine preserves a competing reservation created at mkdir', t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const stale = ownerFor(exitedPid());
  const ownerFile = path.join(lock, 'owner.json');
  const raw = JSON.stringify(stale);
  const reservationName = `llm-providers.json.lock.reclaim.${stale.nonce}`;
  const reservation = path.join(root, reservationName);
  mkdirSync(lock);
  writeFileSync(ownerFile, raw);

  const mkdir = mkdirSync;
  let intervened = false;
  const intercepted = t.mock.method(fs, 'mkdirSync', (target, options) => {
    if (path.basename(target) === reservationName && !intervened) {
      intervened = true;
      mkdir(target);
    }
    return mkdir(target, options);
  });
  syncBuiltinESMExports();
  try {
    assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 0 }), /model_config_lock_busy/);
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.equal(intervened, true);
  assert.deepEqual(readdirSync(reservation), []);
  assert.equal(readFileSync(ownerFile, 'utf8'), raw);
}));

const windowsOnly = { skip: process.platform !== 'win32' };
const isWindowsSharingError = error => ['EBUSY', 'EPERM', 'EACCES'].includes(error.code);

test('quarantine move retries a real Windows owner read handle conflict', windowsOnly, t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  mkdirSync(lock);
  writeFileSync(ownerFile, JSON.stringify(ownerFor(exitedPid())));

  const rename = renameSync;
  const reader = openSync(ownerFile, 'r');
  let moves = 0;
  const intercepted = t.mock.method(fs, 'renameSync', (from, to) => {
    if (++moves === 2) closeSync(reader);
    try { return rename(from, to); }
    catch (error) {
      assert.ok(isWindowsSharingError(error), String(error));
      throw error;
    }
  });
  syncBuiltinESMExports();
  try {
    withModelConfigLock(file, () => assert.equal(JSON.parse(readFileSync(ownerFile)).pid, process.pid), { timeoutMs: 0 });
    assert.equal(moves, 2);
  } finally {
    if (moves < 2) closeSync(reader);
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.deepEqual(readdirSync(root), []);
}));

test('quarantine move preserves a new lock installed during Windows sharing backoff', windowsOnly, t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const displaced = path.join(root, 'original');
  const original = JSON.stringify(ownerFor(exitedPid()));
  const replacement = JSON.stringify(ownerFor(process.pid));
  mkdirSync(lock);
  writeFileSync(ownerFile, original);

  const rename = renameSync;
  const reader = openSync(ownerFile, 'r');
  let released = false;
  const intercepted = t.mock.method(fs, 'renameSync', (from, to) => {
    assert.equal(released, false, 'the new lock must never be moved');
    try { return rename(from, to); }
    catch (error) {
      assert.ok(isWindowsSharingError(error), String(error));
      throw error;
    }
  });
  const wait = t.mock.method(Atomics, 'wait', () => {
    closeSync(reader);
    released = true;
    rename(lock, displaced);
    mkdirSync(lock);
    writeFileSync(ownerFile, replacement);
  });
  syncBuiltinESMExports();
  try {
    assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 0 }), /model_config_lock_busy/);
    assert.equal(intercepted.mock.callCount(), 1);
    assert.equal(wait.mock.callCount(), 1);
  } finally {
    if (!released) closeSync(reader);
    wait.mock.restore();
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.equal(readFileSync(ownerFile, 'utf8'), replacement);
  assert.equal(readFileSync(path.join(displaced, 'owner.json'), 'utf8'), original);
  assert.deepEqual(readdirSync(root).sort(), ['llm-providers.json.lock', 'original']);
}));

test('quarantine move reports persistent Windows denial and removes the empty reservation', windowsOnly, t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const original = JSON.stringify(ownerFor(exitedPid()));
  mkdirSync(lock);
  writeFileSync(ownerFile, original);
  const denied = Object.assign(new Error('persistent rename denial'), { code: 'EACCES' });
  const intercepted = t.mock.method(fs, 'renameSync', () => { throw denied; });
  syncBuiltinESMExports();
  try {
    assert.throws(() => withModelConfigLock(file, assert.fail), denied);
    assert.equal(intercepted.mock.callCount(), 21);
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.equal(readFileSync(ownerFile, 'utf8'), original);
  assert.deepEqual(readdirSync(root), ['llm-providers.json.lock']);
}));

test('quarantine owner removal retries a Windows sharing conflict', windowsOnly, t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const stale = ownerFor(exitedPid());
  mkdirSync(lock);
  writeFileSync(path.join(lock, 'owner.json'), JSON.stringify(stale));
  const unlink = unlinkSync;
  let attempts = 0;
  const intercepted = t.mock.method(fs, 'unlinkSync', file => {
    if (file.includes(`.reclaim.${stale.nonce}`) && ++attempts === 1) {
      throw Object.assign(new Error('owner file still open'), { code: 'EBUSY' });
    }
    return unlink(file);
  });
  syncBuiltinESMExports();
  try {
    withModelConfigLock(file, () => {}, { timeoutMs: 0 });
    assert.equal(attempts, 2);
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.deepEqual(readdirSync(root), []);
}));

test('quarantine mkdir retries Windows delete-pending and reports persistent denial', windowsOnly, t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const stale = ownerFor(exitedPid());
  const reservationName = `llm-providers.json.lock.reclaim.${stale.nonce}`;
  mkdirSync(lock);
  writeFileSync(ownerFile, JSON.stringify(stale));

  const mkdir = mkdirSync;
  const denied = Object.assign(new Error('mkdir access denied'), { code: 'EPERM' });
  let lockAttempts = 0;
  let reservationAttempts = 0;
  let persistent = false;
  const intercepted = t.mock.method(fs, 'mkdirSync', (target, options) => {
    const name = path.basename(target);
    if (name === reservationName && ++reservationAttempts === 1) throw denied;
    if (name === path.basename(lock) && (++lockAttempts === 2 || persistent)) throw denied;
    return mkdir(target, options);
  });
  syncBuiltinESMExports();
  try {
    withModelConfigLock(file, () => {}, { timeoutMs: 0 });
    assert.equal(reservationAttempts, 2);
    assert.equal(lockAttempts, 3);
    persistent = true;
    assert.throws(() => withModelConfigLock(file, assert.fail), denied);
    assert.equal(lockAttempts, 12);
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.deepEqual(readdirSync(root), []);
}));

test('owner symlinks are preserved and a changed nonce fences the holder', () => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const outside = path.join(root, 'outside');
  const raw = JSON.stringify(ownerFor(exitedPid()));
  mkdirSync(lock);
  writeFileSync(outside, raw);
  symlinkSync(outside, ownerFile);
  assert.throws(() => withModelConfigLock(file, assert.fail, { timeoutMs: 20 }), /model_config_lock_busy/);
  assert.equal(readFileSync(outside, 'utf8'), raw);
  assert.equal(reclaimEmptyLegacyModelConfigLock(file), false);
  unlinkSync(ownerFile);
  rmdirSync(lock);

  assert.throws(() => withModelConfigLock(file, () => {
    writeFileSync(ownerFile, raw);
  }), /model_config_lock_changed/);
  assert.equal(readFileSync(ownerFile, 'utf8'), raw);
}));

test('quarantine preserves a live replacement moved after the last identity check', t => fixture((file, root) => {
  const lock = `${file}.lock`;
  const ownerFile = path.join(lock, 'owner.json');
  const stale = JSON.stringify(ownerFor(exitedPid()));
  const replacement = JSON.stringify(ownerFor(process.pid));
  mkdirSync(lock);
  writeFileSync(ownerFile, stale);
  const rename = renameSync;
  let moved;
  const intercepted = t.mock.method(fs, 'renameSync', (from, to) => {
    if (to.includes('.lock.reclaim.')) {
      moved = to;
      rename(from, path.join(root, 'original'));
      mkdirSync(from);
      writeFileSync(path.join(from, 'owner.json'), replacement);
      writeFileSync(path.join(from, 'unknown'), 'preserve me');
    }
    return rename(from, to);
  });
  syncBuiltinESMExports();
  try {
    assert.throws(() => withModelConfigLock(file, assert.fail), /model_config_lock_changed/);
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.equal(readFileSync(path.join(moved, 'owner.json'), 'utf8'), replacement);
  assert.equal(readFileSync(path.join(moved, 'unknown'), 'utf8'), 'preserve me');
  assert.equal(readFileSync(path.join(root, 'original', 'owner.json'), 'utf8'), stale);
}));

test('an owner publication error removes only the file created by this attempt', t => fixture((file, root) => {
  const write = writeFileSync;
  const noSpace = Object.assign(Error('simulated partial write'), { code: 'ENOSPC' });
  const intercepted = t.mock.method(fs, 'writeFileSync', fd => {
    write(fd, '{"version":');
    throw noSpace;
  });
  syncBuiltinESMExports();
  try {
    assert.throws(() => withModelConfigLock(file, assert.fail), noSpace);
  } finally {
    intercepted.mock.restore();
    syncBuiltinESMExports();
  }
  assert.deepEqual(readdirSync(root), []);
  withModelConfigLock(file, () => {});
}));
