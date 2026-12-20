import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { unlinkSync, writeFileSync } from 'node:fs';
import { readFile, readdir, readlink } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

import { compareVersions } from './update-version.mjs';

const exec = promisify(execFile);
const PROCESS_PROBE_TIMEOUT_MS = 500;

export function sameDaemon(left, right) {
  return Boolean(left && right && left.pid === right.pid && left.authToken === right.authToken);
}

export function daemonHandoffError(code, message, cause) {
  return Object.assign(new Error(message, { cause }), { code, daemonHandoff: true });
}

export function daemonVersionIsOlder(actual, expected) {
  try {
    return compareVersions(actual, expected) < 0;
  } catch {
    return false;
  }
}

export function daemonConnectOptions({ transport, endpoint }) {
  if (transport === 'tcp') {
    const address = new URL(endpoint.startsWith('tcp://') ? endpoint : `tcp://${endpoint}`);
    if (!['127.0.0.1', '[::1]'].includes(address.hostname)
      || !address.port || address.username || address.password || address.pathname
      || address.search || address.hash) {
      throw new Error('Peer Core daemon TCP endpoint must be a loopback address with a port');
    }
    return { host: address.hostname.replace(/^\[|\]$/g, ''), port: Number(address.port) };
  }
  if (endpoint.startsWith('/') || endpoint.startsWith('\\\\.\\pipe\\')) return { path: endpoint };
  throw new Error('Invalid local Peer Core daemon endpoint');
}

function isDaemonProcessGone(pid) {
  try {
    process.kill(pid, 0);
    return false;
  } catch (error) {
    return error.code === 'ESRCH';
  }
}

export async function waitForDaemonExit(pid, deadline) {
  while (!isDaemonProcessGone(pid)) {
    const remaining = deadline - Date.now();
    if (remaining <= 0) return false;
    await delay(Math.min(30, remaining));
  }
  return true;
}

async function unixDaemonIdentity({ pid, startedAt }) {
  const recordedStart = Date.parse(startedAt);
  if (!Number.isFinite(recordedStart)) return null;
  try {
    const options = {
      env: { ...process.env, LC_ALL: 'C', TZ: 'UTC' },
      timeout: PROCESS_PROBE_TIMEOUT_MS,
    };
    if (process.platform === 'linux') {
      // Linux permits the process to change its comm name, independently of
      // its executable or argv. Use the kernel's executable and start identity.
      const proc = '/proc/' + pid;
      const [executable, cmdline, stat, started] = await Promise.all([
        readlink(path.join(proc, 'exe')),
        readFile(path.join(proc, 'cmdline'), 'utf8'),
        readFile(path.join(proc, 'stat'), 'utf8'),
        exec('/bin/ps', ['-p', String(pid), '-o', 'lstart='], options),
      ]);
      const [argv0, command, mode, trailing, ...extra] = cmdline.split('\0');
      if (path.basename(executable.replace(/ \(deleted\)$/u, '')) !== 'peer-native'
        || path.basename(argv0) !== 'peer-native' || command !== 'core' || mode !== '--daemon'
        || trailing !== '' || extra.length > 0) return null;
      if (!matchesRecordedStart(started.stdout.trim(), recordedStart)) return null;
      const startTicks = stat.slice(stat.lastIndexOf(') ') + 2).split(/\s+/u)[19];
      return /^\d+$/u.test(startTicks ?? '') ? startTicks : null;
    }
    const { stdout: identity } = await exec('/bin/ps', [
      '-ww', '-p', String(pid), '-o', 'lstart=', '-o', 'ucomm=', '-o', 'args=',
    ], options);
    const match = identity.trim().match(/^(.{24})\s+peer-native\s+(?:.*\/)?peer-native core --daemon$/u);
    return match && matchesRecordedStart(match[1], recordedStart) ? identity : null;
  } catch {
    return null;
  }
}

function matchesRecordedStart(psStart, recordedStart) {
  const difference = recordedStart - Date.parse(psStart + ' UTC');
  // ps provides a wall-clock estimate rounded to seconds.
  return difference >= -1_000 && difference < 30_000;
}

export async function ownsUnixEndpoint({ pid, endpoint }, deadline) {
  try {
    if (process.platform === 'linux') {
      const socketTable = await readFile('/proc/net/unix', 'utf8');
      const listenerInodes = new Set();
      for (const entry of socketTable.split('\n')) {
        const match = entry.match(/^\S+\s+\S+\s+\S+\s+00010000\s+0001\s+01\s+(\d+)\s+(.*)$/u);
        if (match?.[2] === endpoint) listenerInodes.add('socket:[' + match[1] + ']');
      }
      const procFd = '/proc/' + pid + '/fd';
      const handles = await readdir(procFd);
      for (const handle of handles) {
        if (Date.now() >= deadline) return false;
        const link = await readlink(path.join(procFd, handle)).catch(() => null);
        if (listenerInodes.has(link)) return true;
      }
      return false;
    }
    const { stdout } = await exec('/usr/sbin/lsof', ['-nP', '-a', '-p', String(pid), '-U', '-Fn'], {
      timeout: PROCESS_PROBE_TIMEOUT_MS,
    });
    const name = `n${endpoint}`;
    return stdout.split('\n').some(line => line === name || line.startsWith(`${name} type=`));
  } catch {
    return false;
  }
}

export async function isLegacyUnixDaemon(descriptor) {
  return process.platform !== 'win32' && Boolean(await unixDaemonIdentity(descriptor));
}

export async function signalLegacyDaemon(descriptor, readCurrent, { authenticated, dataHome, deadline }) {
  // Windows detached processes have no catchable SIGTERM equivalent. Their
  // supported daemon versions use the authenticated shutdown RPC.
  if (process.platform === 'win32' || !sameDaemon(readCurrent(), descriptor)) return false;
  const identity = await unixDaemonIdentity(descriptor);
  if (!identity || (!authenticated && !await ownsUnixEndpoint(descriptor, deadline))) return false;
  const currentIdentity = await unixDaemonIdentity(descriptor);
  const current = readCurrent();
  if (currentIdentity !== identity || !sameDaemon(current, descriptor)
    || current.serverVersion !== descriptor.serverVersion || current.endpoint !== descriptor.endpoint) {
    return false;
  }
  // Concurrent upgraders may both authenticate before the first signal is sent.
  // Keep the claim for this generation until it exits or the wait expires.
  const instance = createHash('sha256').update(descriptor.authToken).digest('hex').slice(0, 24);
  const claim = path.join(dataHome, `.core-daemon-sigterm-${descriptor.pid}-${instance}`);
  try {
    writeFileSync(claim, '', { flag: 'wx', mode: 0o600 });
  } catch (error) {
    if (error.code === 'EEXIST') return false;
    throw error;
  }
  try {
    if (Date.now() >= deadline || !sameDaemon(readCurrent(), descriptor) || isDaemonProcessGone(descriptor.pid)) return false;
    process.kill(descriptor.pid, 'SIGTERM');
    await waitForDaemonExit(descriptor.pid, deadline);
    return true;
  } catch (error) {
    if (error.code === 'ESRCH') return false;
    throw error;
  } finally {
    unlinkSync(claim);
  }
}

// Core refuses legacy stores before opening a JSON-RPC channel. Only accept the
// structured CLI startup record, never infer a cutover from arbitrary log text.
export function offlineCutoverError(line) {
  const record = /^peer(?: core --daemon)?: (\{[^\n]+\})$/.exec(line.trim());
  if (!record) return;
  try {
    const {code, userVersion} = JSON.parse(record[1]);
    if (code === 'offline_cutover_required' && Number.isInteger(userVersion) && userVersion >= 0 && userVersion <= 9) {
      return Object.assign(new Error(code), {code, data: {code, userVersion}});
    }
  } catch { /* Non-JSON diagnostic */ }
}
