// Shared mkdir directory-lock protocol compatible with Rust `peer-store`.
// Used by device-local stores (automation-store, project-registry).
import {
  constants, closeSync, fstatSync, lstatSync, mkdirSync, openSync, opendirSync,
  readSync, realpathSync, renameSync, rmdirSync, unlinkSync, writeFileSync,
} from 'node:fs';
import { randomUUID } from 'node:crypto';
import { hostname } from 'node:os';
import path from 'node:path';

const owners = new Map();
const pause = new Int32Array(new SharedArrayBuffer(4));
const OWNER_FILE = 'owner.json';
const MAX_OWNER_BYTES = 1024;
const NOFOLLOW_READ = constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK;
const WINDOWS_LOCK_RETRIES = 20;
const WINDOWS_MKDIR_RETRIES = 8;
const LOCK_RETRY_MS = 5;

function fail(code) { throw new Error(code); }
const stamp = s => `${s.dev}:${s.ino}:${s.size}:${s.mtimeNs}:${s.ctimeNs}`;
const record = v => v !== null && typeof v === 'object' && !Array.isArray(v);
const canonicalFile = file => path.join(realpathSync(path.dirname(file)), path.basename(file));
const objectId = stat => `${stat.dev}:${stat.ino}`;

function readFileBounded(fd, bytes) {
  let used = 0;
  while (used < bytes.length) {
    const count = readSync(fd, bytes, used, bytes.length - used, null);
    if (!count) break;
    used += count;
  }
  return used;
}

function lockIdentity(lock) {
  try {
    const stat = lstatSync(lock, { bigint: true });
    if (!stat.isDirectory() || stat.isSymbolicLink()) fail('model_config_lock_invalid');
    return objectId(stat);
  } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw error;
  }
}

function validHost(host) {
  return typeof host === 'string' && host.isWellFormed() && Buffer.byteLength(host) <= 255
    && host.length > 0 && !/[\x00-\x20\x7f]/.test(host);
}

function readLockOwner(lock) {
  const file = path.join(lock, OWNER_FILE);
  let fd;
  try {
    const before = lstatSync(file, { bigint: true });
    if (!before.isFile() || before.size > BigInt(MAX_OWNER_BYTES)) return null;
    fd = openSync(file, NOFOLLOW_READ);
    if (stamp(fstatSync(fd, { bigint: true })) !== stamp(before)) return null;
    const bytes = Buffer.alloc(MAX_OWNER_BYTES + 1);
    const count = readFileBounded(fd, bytes);
    if (BigInt(count) !== before.size || stamp(lstatSync(file, { bigint: true })) !== stamp(before)) return null;
    const content = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes.subarray(0, count));
    const owner = JSON.parse(content);
    if (!record(owner) || Object.keys(owner).length !== 5 || owner.version !== 1
      || !Number.isInteger(owner.pid) || owner.pid <= 0 || owner.pid > 0x7fffffff
      || !validHost(owner.host)
      || !Number.isSafeInteger(owner.createdAtMs) || owner.createdAtMs <= 0
      || typeof owner.nonce !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(owner.nonce)) return null;
    const tokens = content.match(/"(?:\\.|[^"\\])*"(?:\s*:)?|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g) ?? [];
    if (tokens.filter(token => token.endsWith(':')).length !== 5
      || tokens.some(token => !token.startsWith('"') && !/^\d+$/.test(token))) return null;
    return owner;
  } catch {
    return null;
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

function hasLockBody(lock, nonce) {
  const dir = opendirSync(lock);
  let onlyOwner;
  try {
    const first = dir.readSync();
    if (nonce === null) return first === null;
    onlyOwner = first?.name === OWNER_FILE && dir.readSync() === null;
  } finally { dir.closeSync(); }
  return onlyOwner && readLockOwner(lock)?.nonce === nonce;
}

function lockMatches(lock, id, nonce) {
  try { return lockIdentity(lock) === id && hasLockBody(lock, nonce) && lockIdentity(lock) === id; }
  catch { return false; }
}

function windowsLockConflict(error) {
  return process.platform === 'win32' && ['EPERM', 'EACCES', 'EBUSY'].includes(error.code);
}

function removeLockDirectory(lock, id) {
  for (let attempt = 0; ; attempt++) {
    if (lockIdentity(lock) !== id) fail('model_config_lock_changed');
    try { rmdirSync(lock); return; }
    catch (error) {
      if (attempt === WINDOWS_LOCK_RETRIES || !(windowsLockConflict(error)
        || (process.platform === 'win32' && error.code === 'ENOTEMPTY'))) throw error;
      Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
    }
  }
}

function removeOwnedLock(lock, id, nonce) {
  for (let attempt = 0; ; attempt++) {
    if (!lockMatches(lock, id, nonce)) fail('model_config_lock_changed');
    if (nonce === null) break;
    try { unlinkSync(path.join(lock, OWNER_FILE)); break; }
    catch (error) {
      if (attempt === WINDOWS_LOCK_RETRIES || !windowsLockConflict(error)) throw error;
      Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
    }
  }
  removeLockDirectory(lock, id);
}

function quarantineMissing(targetPath) {
  try { lstatSync(targetPath); return false; }
  catch (error) { return error.code === 'ENOENT'; }
}

function moveToQuarantine(lock, moved, id, nonce) {
  for (let attempt = 0; ; attempt++) {
    if (!lockMatches(lock, id, nonce)) return false;
    if (!quarantineMissing(moved)) fail('model_config_lock_changed');
    try { renameSync(lock, moved); break; }
    catch (error) {
      if (['ENOENT', 'EEXIST', 'ENOTEMPTY'].includes(error.code) || !lockMatches(lock, id, nonce)) return false;
      if (attempt === WINDOWS_LOCK_RETRIES || !windowsLockConflict(error)) throw error;
      Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
    }
  }
  try { removeOwnedLock(moved, id, nonce); }
  catch {
    fail('model_config_lock_changed');
  }
  return true;
}

function quarantineLock(lock, id, nonce) {
  if (!lockMatches(lock, id, nonce)) return false;
  const reservation = `${lock}.reclaim.${nonce ?? randomUUID()}`;
  for (let attempt = 0; ; attempt++) {
    try { mkdirSync(reservation, { mode: 0o700 }); break; }
    catch (error) {
      if (error.code === 'EEXIST' || !lockMatches(lock, id, nonce)) return false;
      if (attempt === WINDOWS_MKDIR_RETRIES || !windowsLockConflict(error)) throw error;
      Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
      if (!lockMatches(lock, id, nonce)) return false;
    }
  }
  const reservationId = lockIdentity(reservation);
  if (reservationId === null) fail('model_config_lock_changed');
  let won;
  try {
    won = moveToQuarantine(lock, path.join(reservation, 'lock'), id, nonce);
  } catch (error) {
    try { removeLockDirectory(reservation, reservationId); } catch { /* Keep the original failure. */ }
    throw error;
  }
  removeLockDirectory(reservation, reservationId);
  return won;
}

function isDead(pid) {
  try { process.kill(pid, 0); return false; }
  catch (error) { return error.code === 'ESRCH'; }
}

function initializeLock(lock, identity, metadata) {
  const file = path.join(lock, OWNER_FILE);
  let openedId;
  try {
    const fd = openSync(file, 'wx', 0o600);
    try {
      openedId = objectId(fstatSync(fd, { bigint: true }));
      writeFileSync(fd, JSON.stringify(metadata));
    } finally { closeSync(fd); }
  } catch (error) {
    try {
      if (lockIdentity(lock) === identity) {
        if (openedId !== undefined) {
          const stat = lstatSync(file, { bigint: true });
          if (stat.isFile() && objectId(stat) === openedId) unlinkSync(file);
        }
        rmdirSync(lock);
      }
    } catch { /* Preserve an unknown body and report the original write error. */ }
    throw error;
  }
}

function ownershipError(owner) {
  fail(owner.committed ? 'model_config_commit_unknown' : 'model_config_lock_changed');
}

function checkLock(lock, owner) {
  let current;
  try {
    current = lockIdentity(lock) === owner.id && readLockOwner(lock)?.nonce === owner.nonce
      && lockIdentity(lock) === owner.id;
  } catch { ownershipError(owner); }
  if (!current) ownershipError(owner);
}

export function withRecoverableDirectoryLock(file, action, { timeoutMs = 1000 } = {}) {
  mkdirSync(path.dirname(file), { recursive: true });
  const canonical = canonicalFile(file);
  const lock = `${canonical}.lock`;
  const existing = owners.get(canonical);
  if (existing) { checkLock(lock, existing); return action(() => checkLock(lock, existing)); }
  const host = hostname();
  const metadata = { version: 1, pid: process.pid, host, createdAtMs: Date.now(), nonce: randomUUID() };
  if (!validHost(host) || metadata.createdAtMs <= 0) fail('model_config_lock_invalid');
  const deadline = performance.now() + timeoutMs;
  let firstContention = true;
  let mkdirRetries = 0;
  for (;;) {
    try { mkdirSync(lock, { mode: 0o700 }); break; }
    catch (error) {
      if (error.code !== 'EEXIST') {
        if (mkdirRetries === WINDOWS_MKDIR_RETRIES || !windowsLockConflict(error)) throw error;
        mkdirRetries++;
        Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
        continue;
      }
      if (performance.now() >= deadline && !(timeoutMs === 0 && firstContention)) fail('model_config_lock_busy');
      firstContention = false;
      const id = lockIdentity(lock);
      if (id !== null) {
        const owner = readLockOwner(lock);
        if (owner?.host === host && owner.pid !== process.pid && isDead(owner.pid)
          && quarantineLock(lock, id, owner.nonce)) continue;
      }
      const remaining = deadline - performance.now();
      if (remaining <= 0) fail('model_config_lock_busy');
      if (id !== null) Atomics.wait(pause, 0, 0, Math.min(LOCK_RETRY_MS, remaining));
    }
  }
  const owner = { id: lockIdentity(lock), nonce: metadata.nonce, committed: false };
  if (owner.id === null) fail('model_config_lock_changed');
  initializeLock(lock, owner.id, metadata);
  checkLock(lock, owner);
  owners.set(canonical, owner);
  try {
    const result = action(() => checkLock(lock, owner));
    if (result && typeof result.then === 'function') fail('model_config_async_transaction');
    checkLock(lock, owner);
    return result;
  } finally {
    owners.delete(canonical);
    try { removeOwnedLock(lock, owner.id, owner.nonce); }
    catch { ownershipError(owner); }
  }
}
