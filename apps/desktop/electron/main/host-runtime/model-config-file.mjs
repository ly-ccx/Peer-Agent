// Shared configuration ownership; no credential, model or execution authority.
import { constants, closeSync, existsSync, fstatSync, fsyncSync, lstatSync, mkdirSync,
  openSync, opendirSync, readSync, realpathSync, renameSync, rmdirSync, unlinkSync, writeFileSync } from 'node:fs';
import { createHash, randomUUID } from 'node:crypto';
import { hostname } from 'node:os';
import path from 'node:path';

/** @param {object | null | undefined} row @returns {string | null} */
export function retiredModelConfigCode(row) {
  const field = (name) => typeof row?.[name] === 'string' ? row[name].trim().toLowerCase() : '';
  if (['channelId', 'provider', 'providerType'].some(name => field(name) === 'qoder')
    || ['wire', 'wireOverride', 'resolvedWire'].some(name => field(name) === 'qoder-private')) {
    return 'unsupported_provider';
  }
  if (typeof row?.baseUrl === 'string' && URL.parse(row.baseUrl)?.hostname === 'cloudcode-pa.googleapis.com') {
    return 'unsupported_provider';
  }
  if (['qoder_local_auth', 'local_cli', 'oauth_google'].includes(field('authMethod'))) {
    return 'unsupported_auth_method';
  }
  return null;
}

const MAX_BYTES = 1024 * 1024;
export const MODEL_OAUTH_HINT_FIELDS = Object.freeze(['oauthConfigured', 'oauthExpires', 'oauthAccountId']);
export function modelConfigBinding(value) {
  const operational = { ...value };
  for (const field of MODEL_OAUTH_HINT_FIELDS) delete operational[field];
  // Retain all other ordering, including case-overlapping custom HTTP headers.
  return JSON.stringify(operational);
}
const owners = new Map();
const pause = new Int32Array(new SharedArrayBuffer(4));
/** @param {string} code @returns {never} */
function fail(code) { throw new Error(code); }
const stamp = s => `${s.dev}:${s.ino}:${s.size}:${s.mtimeNs}:${s.ctimeNs}`;
const identity = file => {
  try {
    const s = lstatSync(file, { bigint: true });
    if (!s.isFile() && !s.isDirectory()) fail('model_config_file_invalid');
    return stamp(s);
  } catch (error) { if (error.code === 'ENOENT') return null; throw error; }
};
const revision = (id, bytes) => `${createHash('sha256').update(id === null ? 'missing\n' : `${id}\n`).digest('hex')}:${createHash('sha256').update(bytes).digest('hex')}`;
const record = v => v !== null && typeof v === 'object' && !Array.isArray(v);
const canonicalFile = file => path.join(realpathSync(path.dirname(file)), path.basename(file));
function checkJsonBudget(content) {
  // Count source values before JSON.parse, including overwritten duplicate
  // members, matching Rust's bounded decoder rather than only the final tree.
  const tokens = /"(?:\\.|[^"\\])*"|-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null|[{}\[\]]/g;
  let nodes=0,depth=0;
  for (const token of content.matchAll(tokens)) {
    const text=token[0];
    if (text==='}' || text===']') { depth--; continue; }
    if (text.startsWith('"') && /^\s*:/.test(content.slice(token.index + text.length))) continue;
    if (++nodes>16384 || depth>32) fail('model_config_limit');
    if (text==='{' || text==='[') depth++;
  }
}
function validate(value) {
  let nodes = 0;
  const visit = (v, depth) => {
    if (++nodes > 16384 || depth > 32) fail('model_config_limit');
    if (v && typeof v === 'object') for (const child of Object.values(v)) visit(child, depth + 1);
  };
  visit(value, 0);
  if (record(value) && value.version !== undefined && value.version !== 2) fail('model_config_version_unsupported');
  const arrays = Array.isArray(value) ? [value]
    : record(value) && Array.isArray(value.channels) && Array.isArray(value.models) ? [value.channels, value.models]
    : record(value) && value.version === undefined && Array.isArray(value.providers) ? [value.providers] : null;
  if (!arrays || arrays.some(rows => rows.some(row => !record(row)))) fail('model_config_invalid');
  return value;
}
export function readModelConfigFile(file) {
  const id = identity(file);
  if (id === null) return { value: { version: 2, channels: [], models: [] }, revision: revision(null, ''), content: null };
  let fd;
  try {
    fd = openSync(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    const stat = fstatSync(fd, { bigint: true });
    if (stamp(stat) !== id) fail('model_config_changed');
    if (!stat.isFile()) fail('model_config_file_invalid');
    if (stat.size > BigInt(MAX_BYTES)) fail('model_config_limit');
    // Bound the read even if an uncooperative writer grows this open file.
    const bytes = Buffer.alloc(MAX_BYTES + 1);
    const count = readFileBounded(fd, bytes);
    if (count > MAX_BYTES) fail('model_config_limit');
    if (identity(file) !== id) fail('model_config_changed');
    let content;
    try { content = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes.subarray(0, count)); }
    catch { fail('model_config_invalid'); }
    checkJsonBudget(content);
    let value;
    try { value = JSON.parse(content); } catch { fail('model_config_invalid'); }
    return { value: validate(value), revision: revision(id, bytes.subarray(0, count)), content };
  } finally { if (fd !== undefined) closeSync(fd); }
}
// readFileSync(fd) is unbounded if the file grows after stat.
function readFileBounded(fd, bytes) {
  let used = 0;
  while (used < bytes.length) {
    const count = readSync(fd, bytes, used, bytes.length - used, null);
    if (!count) break;
    used += count;
  }
  return used;
}
const OWNER_FILE = 'owner.json';
const MAX_OWNER_BYTES = 1024;
const NOFOLLOW_READ = constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK;
const WINDOWS_LOCK_RETRIES = 20;
const WINDOWS_MKDIR_RETRIES = 8;
const LOCK_RETRY_MS = 5;
// Directory times can change on publication or rename. Some filesystems also
// report birthtime as ctime, so pair the stable file ID with the owner's nonce.
const objectId = stat => `${stat.dev}:${stat.ino}`;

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
    // JSON.parse collapses duplicate keys and accepts floats that deserialize
    // differently in Rust. The owner document has five scalar fields.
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

function validHost(host) {
  return typeof host === 'string' && host.isWellFormed() && Buffer.byteLength(host) <= 255
    && host.length > 0 && !/[\x00-\x20\x7f]/.test(host);
}

function hasLockBody(lock, nonce) {
  const dir = opendirSync(lock);
  let onlyOwner;
  try {
    const first = dir.readSync();
    if (nonce === null) return first === null;
    onlyOwner = first?.name === OWNER_FILE && dir.readSync() === null;
  } finally { dir.closeSync(); }
  // An NTFS directory enumeration can block a concurrent rename.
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
      // A Windows probe can keep an already unlinked entry pending until its
      // handle closes. Retry rmdir so unknown contents stay untouched.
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

function quarantineMissing(path) {
  try { lstatSync(path); return false; }
  catch (error) { return error.code === 'ENOENT'; }
}

function quarantineLock(lock, id, nonce) {
  if (!lockMatches(lock, id, nonce)) return false;
  const reservation = `${lock}.reclaim.${nonce ?? randomUUID()}`;
  // Node and Rust elect a single reclaimer with mkdir before any move.
  // An existing quarantine belongs to another attempt or has unknown contents.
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
    // rmdir preserves a quarantine that contains a displaced or unknown body.
    try { removeLockDirectory(reservation, reservationId); } catch { /* Keep the original failure. */ }
    throw error;
  }
  removeLockDirectory(reservation, reservationId);
  return won;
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
  // rename cannot compare the source identity atomically. Preserve the whole
  // quarantine if a replacement was moved. Its holder's path check fences it.
  try { removeOwnedLock(moved, id, nonce); }
  catch {
    fail('model_config_lock_changed');
  }
  return true;
}

// Offline maintenance only. The caller must have stopped all writers for file,
// including RC.46. An empty directory has no evidence of its owner's liveness.
export function reclaimEmptyLegacyModelConfigLock(file) {
  const lock = `${canonicalFile(file)}.lock`;
  const id = lockIdentity(lock);
  return id !== null && quarantineLock(lock, id, null);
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
    // Remove only what this exclusive create published, even on a short write.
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

// Shared mkdir protocol with Rust. Only a proven dead local owner is eligible
// for online recovery. Legacy and incomplete lock bodies stay busy.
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
        // Delete-pending and persistent permission errors can look the same.
        if (mkdirRetries === WINDOWS_MKDIR_RETRIES || !windowsLockConflict(error)) throw error;
        mkdirRetries++;
        Atomics.wait(pause, 0, 0, LOCK_RETRY_MS);
        continue;
      }
      // A zero-wait attempt can perform one recovery probe without waiting for a holder.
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
export function withModelConfigLock(file, action, options) {
  return withRecoverableDirectoryLock(file, () => action(), options);
}

export function replaceModelConfigFile(file, expected, value) {
  return withModelConfigLock(file, () => {
    validate(value);
    const content = `${JSON.stringify(value, null, 2)}\n`;
    const bytes = Buffer.from(content);
    if (bytes.length > MAX_BYTES) fail('model_config_limit');
    const current = readModelConfigFile(file);
    if (current.revision !== expected) fail('model_config_changed');
    // Identical UTF-8 bytes leave the revision and file-watch identity intact.
    if (current.content === content) return current;
    const temporary = path.join(path.dirname(file), `.${path.basename(file)}.${randomUUID()}.tmp`);
    const canonical = canonicalFile(file);
    const owner = owners.get(canonical);
    let fd, renamed = false;
    try {
      fd = openSync(temporary, 'wx', 0o600);
      writeFileSync(fd, bytes); fsyncSync(fd); closeSync(fd); fd = undefined;
      if (readModelConfigFile(file).revision !== expected) fail('model_config_changed');
      checkLock(`${canonical}.lock`, owner);
      renameSync(temporary, file); renamed = true;
      owner.committed = true;
      fd = openSync(path.dirname(file), 'r'); fsyncSync(fd); closeSync(fd); fd = undefined;
      return readModelConfigFile(file);
    } catch (error) { if (renamed) fail('model_config_commit_unknown'); throw error; }
    finally {
      if (fd !== undefined) closeSync(fd);
      if (existsSync(temporary)) unlinkSync(temporary);
    }
  });
}
