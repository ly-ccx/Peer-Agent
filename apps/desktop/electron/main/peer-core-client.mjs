import signed from './signed-bundle.cjs';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, lstatSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import {
  ownsUnixEndpoint,
  offlineCutoverError,
  daemonConnectOptions,
  daemonHandoffError,
  daemonVersionIsOlder,
  isLegacyUnixDaemon,
  sameDaemon,
  signalLegacyDaemon,
  waitForDaemonExit,
} from './peer-core-daemon-handoff.mjs';

const WORKSPACE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const MEMORY_FORMAT = path.join('project-runtime', 'memory-format.json');
const MEMORY_FENCE = 'RC.46 memory is archived. Use a supported Peer Agent to access it.\n';
const MEMORY_LEGACY_FILES = ['items.jsonl', 'episodes.jsonl', 'candidates.jsonl', 'snapshots.jsonl', 'curator-clock.json'];

function lstatOptional(target) {
  try {
    const info = lstatSync(target);
    if (info.isSymbolicLink()) throw new Error('memory_path_escape');
    return info;
  } catch (error) {
    if (error?.code === 'ENOENT') return null;
    throw error;
  }
}

function readSmallJson(file, maximum) {
  const info = lstatOptional(file);
  if (!info) return null;
  if (!info.isFile() || info.size > maximum) throw new Error('invalid_memory_format');
  return JSON.parse(readFileSync(file, 'utf8'));
}

function hasLegacyMemoryDrift(root) {
  const projects = path.join(root, 'projects');
  const projectMetadata = lstatOptional(projects);
  if (projectMetadata && !projectMetadata.isDirectory()) return true;
  const homes = [path.join(root, 'memory')];
  if (projectMetadata) {
    for (const entry of readdirSync(projects)) {
      if (!WORKSPACE_UUID.test(entry)) continue;
      const directory = path.join(projects, entry);
      const info = lstatOptional(directory);
      if (info && !info.isDirectory()) return true;
      homes.push(path.join(directory, 'memory'));
    }
  }
  for (const home of homes) {
    const info = lstatOptional(home);
    if (info && !info.isDirectory()) return true;
    for (const name of MEMORY_LEGACY_FILES) {
      const file = path.join(home, name);
      const old = lstatOptional(file);
      if (!old) continue;
      if (!old.isDirectory()) return true;
      const marker = path.join(file, '.peer-migrated-v16');
      const markerInfo = lstatOptional(marker);
      if (!markerInfo?.isFile() || markerInfo.size !== Buffer.byteLength(MEMORY_FENCE)
        || readFileSync(marker, 'utf8') !== MEMORY_FENCE) return true;
    }
  }
  return false;
}

/** Bootstrap projection of the device writer guard. Native Core enforces writes. */
export function readMemoryWriterGuard(root) {
  const result = (code, writerFloor = null) => ({ code, writerFloor, readOnly: code !== 'legacy' });
  let format;
  try {
    lstatOptional(root);
    const runtime = lstatOptional(path.join(root, 'project-runtime'));
    if (runtime && !runtime.isDirectory()) return result('invalid_memory_format');
    const marker = path.join(root, MEMORY_FORMAT);
    if (!lstatOptional(marker)) return result('legacy');
    format = readSmallJson(marker, 4096);
  } catch {
    return result('invalid_memory_format');
  }
  if (Number.isInteger(format?.writerFloor) && format.writerFloor > 16) {
    return result('memory_writer_floor_unsupported', format.writerFloor);
  }
  if (format?.writerFloor !== 16 || format.schemaVersion !== 1
    || typeof format.migrationId !== 'string' || !WORKSPACE_UUID.test(format.migrationId)
    || typeof format.updatedAt !== 'string' || !Number.isFinite(Date.parse(format.updatedAt))
    || !['inventory', 'quiesced', 'staged', 'checked', 'fenced', 'published'].includes(format.phase)
    || Object.keys(format).some((key) => !['writerFloor', 'schemaVersion', 'migrationId', 'updatedAt', 'phase'].includes(key))) {
    return result('invalid_memory_format');
  }
  if (format.phase !== 'published') return result('memory_migration_incomplete', 16);
  try {
    if (!hasLegacyMemoryDrift(root)) return result('legacy_memory_writer_fenced', 16);
  } catch {
    // An unreadable or linked path cannot establish a safe published root.
  }
  return result('legacy_drift_detected', 16);
}

export const PEER_CORE_PROTOCOL_VERSION = 1;
export const PEER_CORE_MAX_FRAME_BYTES = 64 * 1024 * 1024;
const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;
const DEFAULT_SHUTDOWN_TIMEOUT_MS = 2_000;
const FORCE_KILL_GRACE_MS = 1_000;
const DEFAULT_MAX_RESTARTS = 3;
const DEFAULT_DAEMON_READY_TIMEOUT_MS = 5_000;
const DEFAULT_DAEMON_CONNECT_TIMEOUT_MS = 1_500;
const DAEMON_HANDOFF_TIMEOUT_MS = 3_000;
const CORE_SHUTTING_DOWN = -32003;
const RPC_METHOD_NOT_FOUND = -32601;
const MAX_DAEMON_STARTUP_STDERR_BYTES = 2 * 1024;
const MAX_STDERR_LINE_BYTES = 16 * 1024;

export function isPeerCoreClassicEnabled(env = process.env, dataHome = null) {
  if (readMemoryWriterGuard(resolveEffectivePeerDataHome(dataHome, env)).readOnly) return true;
  const flag = env?.PEER_CORE_CLASSIC?.trim?.().toLowerCase?.();
  const engine = env?.PEER_CORE_ENGINE?.trim?.().toLowerCase?.();
  if (flag === '0' || flag === 'false' || flag === 'off') return false;
  if (engine === 'ts' || engine === 'node' || engine === 'legacy') return false;
  if (flag === '1' || flag === 'true' || flag === 'on' || engine === 'rust') return true;
  return true;
}

export function isPeerCoreDaemonEnabled(env = process.env) {
  const flag = env?.PEER_CORE_DAEMON?.trim?.().toLowerCase?.();
  if (flag === '0' || flag === 'false' || flag === 'off') return false;
  return true;
}

export function peerCoreBinaryFilename(platform = process.platform) {
  return platform === 'win32' ? 'peer-native.exe' : 'peer-native';
}

export function resolvePeerCoreBinaryPath({
  explicitPath,
  resourcesPath,
  executablePath,
  repositoryRoot,
  platform = process.platform,
  buildProfile = 'debug',
} = {}) {
  const filename = peerCoreBinaryFilename(platform);
  const envPath = process.env.PEER_CORE_BINARY_PATH?.trim();
  const candidates = [
    explicitPath?.trim(),
    envPath,
    resourcesPath ? path.join(resourcesPath, 'bin', filename) : undefined,
    resourcesPath ? path.join(resourcesPath, filename) : undefined,
    executablePath ? path.join(path.dirname(executablePath), filename) : undefined,
    repositoryRoot ? path.join(repositoryRoot, 'target', buildProfile, filename) : undefined,
    repositoryRoot ? path.join(repositoryRoot, 'target', 'release', filename) : undefined,
  ].filter((candidate, index, list) => Boolean(candidate) && list.indexOf(candidate) === index);

  const resolved = candidates.find((candidate) => existsSync(candidate));
  if (!resolved) {
    const error = new Error(
      `Peer Core native binary (${filename}) not found. Searched: ${candidates.join(', ') || '(none)'}`,
    );
    error.code = 'peer_core_binary_not_found';
    throw error;
  }
  return resolved;
}

export function resolveEffectivePeerDataHome(dataHome, envObj = null) {
  if (typeof dataHome === 'string' && dataHome.trim()) {
    return path.resolve(dataHome.trim());
  }
  const merged = envObj && typeof envObj === 'object' ? envObj : process.env;
  const override = merged?.PEER_AGENT_HOME?.trim?.() || process.env.PEER_AGENT_HOME?.trim?.();
  if (override) {
    return path.resolve(override);
  }
  const homeDir = merged?.HOME?.trim?.() || merged?.USERPROFILE?.trim?.() || os.homedir();
  return path.join(homeDir, '.peer-agent');
}

export function readPeerCoreDaemonDescriptor(dataHome) {
  if (typeof dataHome !== 'string' || !dataHome.trim()) return null;
  const descPath = path.join(dataHome, 'core-daemon.json');
  try {
    const raw = JSON.parse(readFileSync(descPath, 'utf8'));
    if (
      !raw
      || raw.version !== 1
      || typeof raw.endpoint !== 'string'
      || !raw.endpoint.trim()
      || typeof raw.authToken !== 'string'
      || !raw.authToken.trim()
      || !Number.isInteger(raw.pid)
      || raw.pid <= 0
      || raw.pid > 0x7fffffff
    ) {
      return null;
    }
    return raw;
  } catch {
    return null;
  }
}

export const FRAME_DISPATCH_BUDGET_MS = 4;

// Keep the cursor in the original read buffer. Pausing at the slice boundary
// leaves subsequent reads in the stream's bounded native buffer.
export function attachLineReader(stream, { isActive, onLine, onOverflow, onWarning, budget = FRAME_DISPATCH_BUDGET_MS }) {
  const stats = { maxFrameBytes: 0, depth: 0, maxDepth: 0, tickMs: 0, yields: 0, methods: Object.create(null) };
  let queue = [];
  let partial;
  let bytes = 0;
  let queued = 0;
  let offset = 0;
  let pending;
  let stopped = false;
  let lastWarning = -Infinity;
  function stop() {
    stopped = true;
    clearImmediate(pending);
    stream?.off('data', receive);
    queue = [];
    partial = undefined;
    stats.depth = queued = bytes = 0;
  }
  function overflow() {
    stop();
    onOverflow(new Error('Peer Core outbound frame exceeded max limit'));
  }
  function drain() {
    const start = performance.now();
    pending = null;
    while (queue.length) {
      if (stopped || !isActive()) return stop();
      const chunk = queue[0];
      const nl = chunk.indexOf(10, offset);
      const piece = chunk.subarray(offset, nl < 0 ? chunk.length : nl);
      bytes += piece.length;
      if (bytes > PEER_CORE_MAX_FRAME_BYTES) return overflow();
      offset += piece.length + Number(nl >= 0);
      if (offset === chunk.length) {
        queue.shift();
        queued -= chunk.length;
        offset = 0;
      }
      if (nl < 0) {
        // Geometric growth bounds metadata even for one-byte fragments.
        if (!partial || partial.length < bytes) {
          const capacity = Math.min(PEER_CORE_MAX_FRAME_BYTES, Math.max(bytes, (partial?.length ?? 4096) * 2));
          const grown = Buffer.allocUnsafe(capacity);
          partial?.copy(grown, 0, 0, bytes - piece.length);
          partial = grown;
        }
        piece.copy(partial, bytes - piece.length);
      } else {
        stats.maxFrameBytes = Math.max(stats.maxFrameBytes, bytes);
        const full = partial ? Buffer.concat([partial.subarray(0, bytes - piece.length), piece], bytes) : piece;
        partial = undefined;
        bytes = 0;
        const line = full.toString('utf8').replace(/\r$/, '');
        if (line.trim()) onLine(line);
      }
      stats.depth = queue.length + Number(Boolean(partial));
      stats.maxDepth = Math.max(stats.depth, stats.maxDepth);
      stats.tickMs = performance.now() - start;
      if (stats.tickMs >= budget) break;
    }
    if (stats.tickMs > 32 && start - lastWarning > 60_000) {
      lastWarning = start;
      onWarning?.({ timestamp: new Date().toISOString(), ...stats, methods: { ...stats.methods } });
    }
    if (queue.length) {
      stats.yields++;
      stream.pause?.();
      pending = setImmediate(drain);
    } else if (!stopped && stream.isPaused?.()) stream.resume();
  }
  function receive(chunk) {
    if (stopped || !isActive()) return stop();
    if (!chunk.length) return;
    queued += chunk.length;
    if (queue.length >= 128 || queued > 2 * (PEER_CORE_MAX_FRAME_BYTES + 1)) return overflow();
    queue.push(chunk);
    stats.maxDepth = Math.max(stats.maxDepth, queue.length);
    if (!pending) drain();
  }
  stream?.on('data', receive);
  stream?.once('close', stop);
  return { stop, stats };
}

export function createPeerCoreClient(options = {}) {
  const {
    binaryPath = null,
    resolveBinaryPath = null,
    dataHome = null,
    env = null,
    transport = 'stdio',
    fallbackToStdio = false,
    shutdownDaemonOnDispose = false,
    expectedServerVersion = null,
    clientInfo = { name: 'peer-desktop', version: '0.0.0' },
    externalCapabilities = [],
    onNotification = null,
    onReady = null,
    hostHandlers = {},
    embeddedBrowserHost = null,
    onUnexpectedExit = null,
    logger = console,
    spawnImpl = spawn,
    spawnSyncImpl = spawnSync,
    requestTimeoutMs = DEFAULT_REQUEST_TIMEOUT_MS,
    shutdownTimeoutMs = DEFAULT_SHUTDOWN_TIMEOUT_MS,
    daemonReadyTimeoutMs = DEFAULT_DAEMON_READY_TIMEOUT_MS,
    daemonConnectTimeoutMs,
    maxRestarts = DEFAULT_MAX_RESTARTS,
  } = options;

  const bundle = options.signedBundle;
  let boundIdentity;
  let bindingError;
  let state = 'idle'; // 'idle' | 'starting' | 'ready' | 'exited' | 'disposing' | 'disposed'
  let channel = null; // { kind: 'stdio' | 'daemon', generation, writeStream, child?, socket?, endpoint?, descriptor? }
  let activeTransport = transport === 'daemon' ? 'daemon' : 'stdio';
  let activeEndpoint = null;
  let ownedDaemon = false;
  let activePid = null;
  let childGeneration = 0;
  let startPromise = null;
  let disposePromise = null;
  let nextId = 1;
  let serverVersion = null;
  let memoryWriterGuard = null;
  let registeredExternalCapabilities = [];
  let projectSessionCoordinationVersion;
  let cutoverError;
  let restartCount = 0;
  let exitWaiters = [];
  let healthProbeGeneration = null;

  const pending = new Map();

  function defaultHostHandlers() {
    return {
      'host.ping': () => ({ ok: true, surface: 'desktop' }),
      ...hostHandlers,
      ...embeddedBrowserHost?.handlers,
    };
  }

  function resolveBinary() {
    if (bundle) return bundle.resolve().native;
    if (typeof binaryPath === 'string' && binaryPath.trim()) {
      return binaryPath.trim();
    }
    if (typeof resolveBinaryPath === 'function') {
      return resolveBinaryPath();
    }
    return resolvePeerCoreBinaryPath(options);
  }

  function validateMemoryWriter(binary) {
    memoryWriterGuard = readMemoryWriterGuard(resolveEffectivePeerDataHome(dataHome, env));
    if (!memoryWriterGuard.readOnly) return;
    const probe = mkdtempSync(path.join(os.tmpdir(), 'peer-core-writer-floor-'));
    try {
      const result = spawnSyncImpl(binary, ['core', 'memory-writer-floor'], {
        env: { ...buildSpawnEnv(), PEER_AGENT_HOME: probe },
        encoding: 'utf8',
        timeout: 3000,
        windowsHide: true,
      });
      const floor = result.stdout?.trim();
      if (result.status !== 0 || !/^\d+$/.test(floor ?? '') || Number(floor) < 16) {
        throw Object.assign(new Error('memory_writer_floor_unsupported'), { code: 'memory_writer_floor_unsupported', readOnly: true });
      }
    } finally {
      rmSync(probe, { recursive: true, force: true });
    }
  }

  function checkInitializedWriter(initResult) {
    if (!memoryWriterGuard?.readOnly) return;
    if (!(initResult?.memoryWriterGuard?.writerFloor >= 16) || initResult.memoryWriterGuard.readOnly !== true) {
      throw Object.assign(new Error('memory_writer_floor_unsupported'), { code: 'memory_writer_floor_unsupported', readOnly: true });
    }
    if (memoryWriterGuard.code !== 'legacy_memory_writer_fenced') {
      logger?.warn?.('[peer-core] read-only memory root', memoryWriterGuard);
    }
  }

  function buildSpawnEnv() {
    return {
      ...process.env,
      ...(env && typeof env === 'object' ? env : {}),
      ...(dataHome ? { PEER_AGENT_HOME: dataHome } : {}),
    };
  }

  function rejectAllPending(reason) {
    for (const [, entry] of pending.entries()) {
      clearTimeout(entry.timer);
      entry.reject(new Error(reason));
    }
    pending.clear();
  }

  function resolveExitWaiters() {
    const waiters = exitWaiters;
    exitWaiters = [];
    for (const resolve of waiters) resolve();
  }

  function isChildAlive(target) {
    return Boolean(target && target.exitCode === null && target.signalCode === null);
  }

  function isSocketAlive(targetSocket) {
    return Boolean(targetSocket && !targetSocket.destroyed && targetSocket.writable);
  }

  function isChannelAlive(target = channel) {
    if (!target) return false;
    return target.kind === 'daemon'
      ? isSocketAlive(target.socket)
      : isChildAlive(target.child);
  }

  function writeFrame(targetChannel, message) {
    const stream = targetChannel?.writeStream;
    if (!stream || stream.destroyed || !stream.writable) {
      return Promise.reject(new Error('peer_core_write_stream_unavailable'));
    }
    let payload;
    try {
      payload = `${JSON.stringify(message)}\n`;
    } catch (error) {
      return Promise.reject(error);
    }
    if (Buffer.byteLength(payload, 'utf8') - 1 > PEER_CORE_MAX_FRAME_BYTES) {
      return Promise.reject(new Error('peer_core_outbound_frame_too_large'));
    }
    return new Promise((resolve, reject) => {
      stream.write(payload, 'utf8', (error) => {
        if (error) reject(error);
        else resolve();
      });
    });
  }

  function probeDaemonChannelHealth(targetChannel) {
    if (
      !targetChannel
      || targetChannel.kind !== 'daemon'
      || targetChannel !== channel
      || state !== 'ready'
      || healthProbeGeneration === targetChannel.generation
    ) {
      return;
    }
    healthProbeGeneration = targetChannel.generation;
    sendRequestOnChannel(targetChannel, 'core.ping', {}, { timeoutMs: 2_500, skipHealthProbe: true })
      .catch(() => {
        if (targetChannel !== channel || state === 'disposing' || state === 'disposed') {
          return;
        }
        logger?.warn?.('[peer-core] daemon socket unresponsive after RPC timeout, resetting connection');
        try {
          targetChannel.socket?.destroy(new Error('Peer Core daemon socket unresponsive after RPC timeout'));
        } catch {
          // Ignore socket destroy failures.
        }
      })
      .finally(() => {
        if (healthProbeGeneration === targetChannel.generation) {
          healthProbeGeneration = null;
        }
      });
  }

  function sendRequestOnChannel(
    targetChannel,
    method,
    params = {},
    { timeoutMs = requestTimeoutMs, skipHealthProbe = false } = {},
  ) {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(Object.assign(new Error(`Peer Core RPC timeout for ${method} (${timeoutMs}ms)`), {
          code: 'peer_core_rpc_timeout',
        }));
        if (
          !skipHealthProbe
          && targetChannel?.kind === 'daemon'
          && method !== 'core.ping'
          && method !== 'core.initialize'
          && method !== 'core.shutdown'
        ) {
          probeDaemonChannelHealth(targetChannel);
        }
      }, timeoutMs);
      timer.unref?.();

      pending.set(id, { resolve, reject, timer, method });
      writeFrame(targetChannel, {
        jsonrpc: '2.0',
        id,
        method,
        params,
      }).catch((error) => {
        if (pending.delete(id)) {
          clearTimeout(timer);
          reject(error);
        }
      });
    });
  }

  async function dispatchHostRequest(targetChannel, generation, msg) {
    const { id, method, params } = msg;
    const handlers = defaultHostHandlers();
    const handler = Object.hasOwn(handlers, method) ? handlers[method] : null;
    if (typeof handler !== 'function') {
      if (generation === childGeneration && state !== 'disposed') {
        await writeFrame(targetChannel, {
          jsonrpc: '2.0',
          id,
          error: { code: -32601, message: `Host method not found: ${method}` },
        }).catch(() => {});
      }
      return;
    }

    if (targetChannel.reverseRequests.has(id)) return;
    const controller = new AbortController();
    targetChannel.reverseRequests.set(id, controller);
    try {
      const result = await handler(params ?? {}, { signal: controller.signal, connection: targetChannel.browserConnection });
      if (!controller.signal.aborted && channel === targetChannel && generation === childGeneration && state !== 'disposed') {
        await writeFrame(targetChannel, {
          jsonrpc: '2.0',
          id,
          result: result ?? null,
        }).catch(() => {});
      }
    } catch (error) {
      const code = Number.isInteger(error?.rpcCode) ? error.rpcCode : -32004;
      const message = error instanceof Error ? error.message : String(error);
      if (!controller.signal.aborted && channel === targetChannel && generation === childGeneration && state !== 'disposed') {
        await writeFrame(targetChannel, {
          jsonrpc: '2.0',
          id,
          error: { code, message },
        }).catch(() => {});
      }
    } finally {
      targetChannel.reverseRequests.delete(id);
    }
  }

  function handleInboundMessage(targetChannel, generation, rawLine) {
    let msg;
    try {
      msg = JSON.parse(rawLine);
      const counts = targetChannel.reader?.stats.methods;
      if (counts && typeof msg?.method === 'string' && /^[a-zA-Z$][a-zA-Z0-9_./-]{0,79}$/.test(msg.method)) {
        const key = counts[msg.method] || Object.keys(counts).length < 128 ? msg.method : 'other';
        counts[key] = (counts[key] ?? 0) + 1;
      }
    } catch (error) {
      logger?.warn?.('[peer-core] ignoring malformed JSON frame from core:', error?.message || error);
      return;
    }
    if (!msg || typeof msg !== 'object' || msg.jsonrpc !== '2.0') {
      return;
    }
    if (!Object.hasOwn(msg, 'method')) {
      const waiter = pending.get(msg.id);
      if (!waiter) {
        if (msg.error) {
          logger?.warn?.('[peer-core] unmatched JSON-RPC error frame:', msg.error.message || msg.error);
          if (msg.id == null && pending.size === 1) {
            const [[onlyId, onlyWaiter]] = pending.entries();
            pending.delete(onlyId);
            clearTimeout(onlyWaiter.timer);
            const rpcError = new Error(msg.error.message || `Peer Core RPC error (${onlyWaiter.method})`);
            rpcError.code = msg.error.code;
            rpcError.data = msg.error.data;
            onlyWaiter.reject(rpcError);
          }
        }
        return;
      }
      pending.delete(msg.id);
      clearTimeout(waiter.timer);
      if (msg.error) {
        const rpcError = new Error(msg.error.message || `Peer Core RPC error (${waiter.method})`);
        rpcError.code = msg.error.code;
        rpcError.data = msg.error.data;
        waiter.reject(rpcError);
      } else {
        waiter.resolve(msg.result);
      }
      return;
    }

    if (typeof msg.method !== 'string') return;
    if (targetChannel.kind === 'daemon' && !targetChannel.initialized) {
      // The server can send notifications or reverse calls in the same read
      // as the initialize reply, before the continuation validates it.
      targetChannel.startupFrameBytes += Buffer.byteLength(rawLine, 'utf8');
      if (targetChannel.startupFrameBytes > PEER_CORE_MAX_FRAME_BYTES) {
        targetChannel.socket.destroy(new Error('Peer Core daemon sent too much data before initialization'));
      } else {
        targetChannel.startupFrames.push(rawLine);
      }
      return;
    }
    if (msg.method === '$/cancelRequest' && !Object.hasOwn(msg, 'id')) {
      targetChannel.reverseRequests.get(msg.params?.id)?.abort();
      return;
    }
    if (Object.hasOwn(msg, 'id')) {
      void dispatchHostRequest(targetChannel, generation, msg);
      return;
    }
    try {
      onNotification?.(msg.method, msg.params);
    } catch (error) {
      logger?.warn?.('[peer-core] notification handler threw:', error?.message || error);
    }
  }

  async function registerBrowserHost(targetChannel) {
    if (!embeddedBrowserHost) return;
    const { connection } = await sendRequestOnChannel(targetChannel, 'browser.host.register');
    if (typeof connection !== 'string' || !connection || channel !== targetChannel) {
      throw new Error('peer_core_browser_registration_failed');
    }
    targetChannel.browserConnection = connection;
  }

  function finalizeChannel(targetChannel, generation, { code = null, signal = null, error = null } = {}) {
    targetChannel.reader?.stop();
    if (targetChannel.browserConnection) embeddedBrowserHost?.disconnect(targetChannel.browserConnection);
    for (const controller of targetChannel.reverseRequests.values()) controller.abort();
    targetChannel.reverseRequests.clear();
    if (generation !== childGeneration) return;
    resolveExitWaiters();

    const unexpected = state !== 'disposing' && state !== 'disposed';
    const detail = error
      ? `Peer Core ${targetChannel.kind} error: ${error.message}`
      : `Peer Core ${targetChannel.kind} exited (${code ?? signal ?? 'closed'})`;
    rejectAllPending(detail);
    if (channel === targetChannel) {
      channel = null;
      activePid = null;
    }
    if (unexpected && !cutoverError && (targetChannel.kind === 'stdio' || targetChannel.initialized)) {
      state = 'exited';
      try {
        onUnexpectedExit?.({ code, signal, error, restartCount, transport: targetChannel.kind });
      } catch (cbErr) {
        logger?.warn?.('[peer-core] onUnexpectedExit handler threw:', cbErr?.message || cbErr);
      }
    }
  }

  function checkServerVersion(actual, descriptorVersion = actual) {
    if (expectedServerVersion === null
      || (actual === expectedServerVersion && descriptorVersion === expectedServerVersion)) return;
    throw daemonHandoffError(
      'peer_core_version_mismatch',
      `Peer Core version mismatch (expected ${expectedServerVersion}, descriptor ${descriptorVersion ?? 'unknown'}, server ${actual ?? 'unknown'})`,
    );
  }

  function attachChildStreams(targetChannel, generation) {
    const spawned = targetChannel.child;
    targetChannel.reader = attachLineReader(spawned.stdout, {
      isActive: () => generation === childGeneration,
      onWarning: options.onFrameWarning,
      onLine: (line) => handleInboundMessage(targetChannel, generation, line),
      onOverflow: (err) => {
        logger?.error?.('[peer-core] protocol framing violation:', err.message);
        rejectAllPending(err.message);
        try {
          spawned.kill('SIGTERM');
        } catch {
          // Ignore errors killing already-exited child.
        }
      },
    });

    let stderrCarry = '';
    spawned.stderr?.on('data', (chunk) => {
      if (generation !== childGeneration) return;
      stderrCarry += chunk.toString('utf8');
      if (stderrCarry.length > MAX_STDERR_LINE_BYTES * 2) {
        stderrCarry = stderrCarry.slice(-MAX_STDERR_LINE_BYTES);
      }
      let nl;
      while ((nl = stderrCarry.indexOf('\n')) !== -1) {
        const line = stderrCarry.slice(0, nl).trim();
        stderrCarry = stderrCarry.slice(nl + 1);
        if (state === 'starting') cutoverError ??= offlineCutoverError(line);
        if (line && !cutoverError) {
          logger?.warn?.('[peer-core:stderr]', line);
        }
      }
    });

    spawned.stdin?.on('error', (error) => {
      if (generation === childGeneration && state !== 'disposing' && state !== 'disposed') {
        logger?.warn?.('[peer-core] stdin error:', error?.message || error);
      }
    });

    let finalized = false;
    const onDone = (code, signal, error = null) => {
      if (finalized) return;
      finalized = true;
      finalizeChannel(targetChannel, generation, { code, signal, error });
    };

    spawned.on('error', (error) => onDone(null, null, error));
    spawned.on('exit', (code, signal) => {
      if (state !== 'starting' || !spawned.stderr) onDone(code, signal);
    });
    spawned.on('close', (code, signal) => onDone(code, signal));
  }

  function attachSocketStreams(targetChannel, generation) {
    const socket = targetChannel.socket;
    targetChannel.reader = attachLineReader(socket, {
      isActive: () => generation === childGeneration,
      onWarning: options.onFrameWarning,
      onLine: (line) => handleInboundMessage(targetChannel, generation, line),
      onOverflow: (err) => {
        logger?.error?.('[peer-core] daemon protocol framing violation:', err.message);
        rejectAllPending(err.message);
        try {
          socket.destroy();
        } catch {
          // Ignore destroy errors.
        }
      },
    });

    let finalized = false;
    let lastError = null;
    const onDone = (error = null) => {
      if (finalized) return;
      finalized = true;
      finalizeChannel(targetChannel, generation, { error: error || lastError });
    };

    socket.on('error', (error) => {
      lastError = error;
      if (generation === childGeneration && state !== 'disposing' && state !== 'disposed') {
        logger?.warn?.('[peer-core] daemon socket error:', error?.message || error);
      }
    });
    socket.on('close', () => onDone(null));
  }

  async function spawnStdioAndInitialize() {
    const resolvedBinary = resolveBinary();
    validateMemoryWriter(resolvedBinary);
    const generation = ++childGeneration;
    const spawned = spawnImpl(resolvedBinary, ['core', '--stdio'], {
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
      env: buildSpawnEnv(),
    });
    const stdioChannel = {
      kind: 'stdio',
      generation,
      reverseRequests: new Map(),
      writeStream: spawned.stdin,
      child: spawned,
    };
    channel = stdioChannel;
    activeTransport = 'stdio';
    activeEndpoint = null;
    ownedDaemon = false;
    activePid = spawned.pid ?? null;
    attachChildStreams(stdioChannel, generation);

    try {
      const initResult = await sendRequestOnChannel(stdioChannel, 'core.initialize', {
        protocolVersion: PEER_CORE_PROTOCOL_VERSION,
        client: clientInfo,
        externalCapabilities,
      });
      if (state === 'disposing' || state === 'disposed' || generation !== childGeneration) {
        throw new Error('peer_core_disposed_during_startup');
      }
      checkInitializedWriter(initResult);
      checkServerVersion(initResult?.server?.version);
      await registerBrowserHost(stdioChannel);
      serverVersion = initResult?.server?.version ?? null;
      activePid = initResult?.pid ?? spawned.pid ?? null;
      projectSessionCoordinationVersion = initResult?.capabilities?.projectSessionCoordinationVersion;
      registeredExternalCapabilities = Array.isArray(initResult?.capabilities?.registeredExternalCapabilities)
        ? [...initResult.capabilities.registeredExternalCapabilities]
        : [];
      state = 'ready';
      reportReady();
      return initResult;
    } catch (error) {
      if (generation === childGeneration && state !== 'disposing' && state !== 'disposed') {
        state = 'exited';
        if (channel === stdioChannel) {
          channel = null;
          activePid = null;
        }
      }
      try {
        if (isChildAlive(spawned)) spawned.kill('SIGTERM');
      } catch {
        // Ignore cleanup kill failures.
      }
      throw cutoverError ?? error;
    }
  }

  function connectSocket(descriptor, timeoutMs) {
    return new Promise((resolve, reject) => {
      const socket = net.createConnection(daemonConnectOptions(descriptor));
      let settled = false;
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        socket.destroy();
        reject(new Error(`Peer Core daemon connect timeout (${timeoutMs}ms)`));
      }, timeoutMs);
      timer.unref?.();

      const onError = (error) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        socket.destroy();
        reject(error);
      };

      socket.once('error', onError);
      socket.once('connect', () => {
        if (settled) {
          socket.destroy();
          return;
        }
        settled = true;
        clearTimeout(timer);
        socket.removeListener('error', onError);
        resolve(socket);
      });
    });
  }

  function daemonDidNotExit(descriptor, cause) {
    return daemonHandoffError(
      'peer_core_daemon_did_not_exit',
      `Peer Core daemon ${descriptor.serverVersion ?? '(unknown version)'} (PID ${descriptor.pid}) did not exit during handoff`,
      cause,
    );
  }

  async function retireDaemon(descriptor, dataRoot, readCurrent, { authenticatedChannel = null, cause } = {}) {
    if (await waitForDaemonExit(descriptor.pid, Date.now())) return;
    const current = readCurrent();
    if (authenticatedChannel && sameDaemon(current, descriptor)
      && current.serverVersion === descriptor.serverVersion && current.endpoint === descriptor.endpoint) {
      const deadline = Date.now() + DAEMON_HANDOFF_TIMEOUT_MS;
      try {
        const result = await sendRequestOnChannel(authenticatedChannel, 'core.shutdown', { shutdownDaemon: true }, {
          timeoutMs: DAEMON_HANDOFF_TIMEOUT_MS,
        });
        if (result?.daemonShutdown !== true) {
          throw daemonHandoffError('peer_core_daemon_shutdown_refused', 'Peer Core daemon declined its shutdown request');
        }
        if (await waitForDaemonExit(descriptor.pid, deadline)) {
          logger?.info?.(`[peer-core] stopped older daemon ${descriptor.serverVersion} (PID ${descriptor.pid}) via core.shutdown`);
          return;
        }
      } catch (error) {
        if (error.daemonHandoff) throw error;
        const lostConnection = !Number.isInteger(error.code) && !isSocketAlive(authenticatedChannel.socket);
        if (error.code !== RPC_METHOD_NOT_FOUND && error.code !== 'peer_core_rpc_timeout' && !lostConnection) {
          throw daemonHandoffError('peer_core_daemon_shutdown_refused', 'Peer Core daemon rejected its shutdown request', error);
        }
        cause = error;
      } finally {
        authenticatedChannel.socket.destroy();
      }
    }
    const deadline = Date.now() + DAEMON_HANDOFF_TIMEOUT_MS;
    const signalled = await signalLegacyDaemon(descriptor, readCurrent, {
      authenticated: Boolean(authenticatedChannel),
      dataHome: dataRoot,
      deadline,
    });
    if (await waitForDaemonExit(descriptor.pid, deadline)) {
      logger?.info?.(`[peer-core] stopped older daemon ${descriptor.serverVersion} (PID ${descriptor.pid})`, {
        via: signalled ? 'SIGTERM' : 'concurrent shutdown',
      });
      return;
    }
    throw daemonDidNotExit(descriptor, cause);
  }

  async function connectToDaemonDescriptor(descriptor, generation, { owned = false, handoff = null } = {}) {
    const identity = bundle?.resolve().identity;
    if (bundle) {
      if (descriptor.serverVersion !== expectedServerVersion
        || !await (bundle.ownsEndpoint ?? ownsUnixEndpoint)(descriptor, Date.now() + DAEMON_HANDOFF_TIMEOUT_MS)) throw signed.blocked();
      bundle.loaded(descriptor.pid, identity.nativeCdhash);
    }
    // Windows publishes the pipe descriptor before Core starts accepting.
    // Concurrent clients can wait for another pipe instance during startup.
    const connectTimeoutMs = daemonConnectTimeoutMs ?? (descriptor.transport === 'named_pipe'
      ? DEFAULT_DAEMON_READY_TIMEOUT_MS
      : DEFAULT_DAEMON_CONNECT_TIMEOUT_MS);
    const socket = await connectSocket(descriptor, connectTimeoutMs);
    const daemonChannel = {
      kind: 'daemon',
      generation,
      reverseRequests: new Map(),
      writeStream: socket,
      socket,
      endpoint: descriptor.endpoint,
      descriptor,
      startupFrames: [],
      startupFrameBytes: 0,
    };
    channel = daemonChannel;
    activeTransport = 'daemon';
    activeEndpoint = descriptor.endpoint;
    ownedDaemon = owned;
    activePid = descriptor.pid;
    attachSocketStreams(daemonChannel, generation);

    try {
      const versionMatches = expectedServerVersion === null || descriptor.serverVersion === expectedServerVersion;
      const initializeTimeoutMs = versionMatches
        ? daemonReadyTimeoutMs
        : (daemonConnectTimeoutMs ?? DEFAULT_DAEMON_CONNECT_TIMEOUT_MS);
      const initResult = await sendRequestOnChannel(daemonChannel, 'core.initialize', {
        protocolVersion: PEER_CORE_PROTOCOL_VERSION,
        client: clientInfo,
        externalCapabilities: versionMatches ? externalCapabilities : [],
        authToken: descriptor.authToken,
        ...(identity ? { bundle: identity } : {}),
      }, {
        timeoutMs: expectedServerVersion === null ? requestTimeoutMs : initializeTimeoutMs,
      });
      if (state === 'disposing' || state === 'disposed' || generation !== childGeneration) {
        throw new Error('peer_core_disposed_during_startup');
      }
      if (!isSocketAlive(socket)) throw new Error('Peer Core daemon closed before initialization');
      const actualVersion = initResult?.server?.version;
      if (bundle) {
        if (actualVersion !== expectedServerVersion || initResult?.pid !== descriptor.pid
          || initResult?.boundCdhash !== identity.nativeCdhash) throw signed.blocked();
        bundle.loaded(descriptor.pid, identity.nativeCdhash);
        boundIdentity = identity;
      }
      if (expectedServerVersion !== null && initResult?.pid !== descriptor.pid) {
        throw daemonHandoffError('peer_core_daemon_identity_mismatch', 'Peer Core daemon handshake PID does not match its descriptor');
      }
      if (handoff && expectedServerVersion !== null
        && actualVersion === descriptor.serverVersion
        && daemonVersionIsOlder(actualVersion, expectedServerVersion)) {
        await retireDaemon(descriptor, handoff.dataRoot, handoff.readCurrent, { authenticatedChannel: daemonChannel });
        return null;
      }
      checkServerVersion(actualVersion, descriptor.serverVersion ?? null);
      checkInitializedWriter(initResult);
      await registerBrowserHost(daemonChannel);
      serverVersion = actualVersion ?? null;
      activePid = initResult?.pid ?? descriptor.pid ?? null;
      projectSessionCoordinationVersion = initResult?.capabilities?.projectSessionCoordinationVersion;
      registeredExternalCapabilities = Array.isArray(initResult?.capabilities?.registeredExternalCapabilities)
        ? [...initResult.capabilities.registeredExternalCapabilities]
        : [];
      daemonChannel.initialized = true;
      state = 'ready';
      reportReady();
      for (const line of daemonChannel.startupFrames) {
        handleInboundMessage(daemonChannel, generation, line);
      }
      daemonChannel.startupFrames.length = 0;
      return initResult;
    } catch (error) {
      if (channel === daemonChannel) {
        channel = null;
        activePid = null;
      }
      if (socket.destroyed && !error.code) error.code = 'peer_core_daemon_startup_disconnected';
      throw error;
    } finally {
      if (!daemonChannel.initialized) socket.destroy();
    }
  }

  function isNewDescriptor(candidate, previousDescriptor) {
    if (!candidate) return false;
    return !sameDaemon(candidate, previousDescriptor);
  }

  function spawnDaemonAndWait(resolvedBinary, effectiveDataHome, previousDescriptor) {
    return new Promise((resolve, reject) => {
      let settled = false;
      let spawned;
      try {
        spawned = spawnImpl(resolvedBinary, ['core', '--daemon'], {
          detached: true,
          stdio: ['ignore', 'pipe', 'pipe'],
          windowsHide: true,
          env: {
            ...buildSpawnEnv(),
            PEER_AGENT_HOME: effectiveDataHome,
          },
        });
      } catch (spawnErr) {
        reject(spawnErr);
        return;
      }

      let stderrTail = Buffer.alloc(0);
      const startupDetail = () => {
        const detail = stderrTail.toString('utf8').trim();
        return detail ? `: ${detail}` : '';
      };
      let stdoutBuf = '';
      let pollTimer = null;
      const cleanup = () => {
        clearTimeout(timeoutTimer);
        if (pollTimer) clearInterval(pollTimer);
        try {
          spawned.stdout?.destroy?.();
        } catch {
          // Ignore stream cleanup failures.
        }
        try {
          // Keep draining while Electron lives, even after readiness fails. A detached
          // Core can outlive Electron, so Core's diagnostic writes also tolerate EPIPE.
          stderrTail = Buffer.alloc(0);
          spawned.stderr?.unref?.();
          spawned.unref?.();
        } catch {
          // Ignore unref failures on custom test spawners.
        }
      };

      const finishResolve = (descriptor) => {
        if (settled) return;
        settled = true;
        cleanup();
        resolve({ descriptor, spawnedPid: spawned.pid ?? descriptor.pid });
      };

      const finishReject = (err) => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(err);
      };

      const tryCheckDescriptor = () => {
        const candidate = readPeerCoreDaemonDescriptor(effectiveDataHome);
        if (isNewDescriptor(candidate, previousDescriptor)) {
          finishResolve(candidate);
          return true;
        }
        return false;
      };

      const timeoutTimer = setTimeout(() => {
        if (tryCheckDescriptor()) return;
        finishReject(new Error(`Peer Core daemon failed to become ready within ${daemonReadyTimeoutMs}ms${startupDetail()}`));
      }, daemonReadyTimeoutMs);
      timeoutTimer.unref?.();

      pollTimer = setInterval(() => {
        tryCheckDescriptor();
      }, 30);
      pollTimer.unref?.();

      spawned.stdout?.on('data', (chunk) => {
        if (settled) return;
        stdoutBuf += chunk.toString('utf8');
        const nl = stdoutBuf.indexOf('\n');
        if (nl !== -1) {
          const line = stdoutBuf.slice(0, nl).trim();
          try {
            const parsed = JSON.parse(line);
            if (parsed?.ok && parsed?.daemon) {
              if (!tryCheckDescriptor()) {
                setTimeout(() => tryCheckDescriptor(), 15).unref?.();
              }
            }
          } catch {
            // Non-JSON line; rely on descriptor polling.
          }
        }
      });

      spawned.stderr?.on('data', (chunk) => {
        if (settled) return;
        stderrTail = Buffer.concat([stderrTail, chunk.subarray(-MAX_DAEMON_STARTUP_STDERR_BYTES)])
          .subarray(-MAX_DAEMON_STARTUP_STDERR_BYTES);
      });
      // An error on the detached child's diagnostic stream is independent of readiness.
      spawned.stderr?.on('error', () => {});

      spawned.once('error', (error) => {
        finishReject(error);
      });

      // ChildProcess 'close' follows stderr EOF, so the startup error includes its final bytes.
      spawned.once('close', (code, signal) => {
        if (settled) return;
        // Another concurrent process may have won startup and written core-daemon.json.
        const candidate = readPeerCoreDaemonDescriptor(effectiveDataHome);
        if (isNewDescriptor(candidate, previousDescriptor)) {
          finishResolve(candidate);
          return;
        }
        cutoverError = offlineCutoverError(stderrTail.toString('utf8').trim().split('\n').at(-1));
        if (cutoverError) { finishReject(cutoverError); return; }
        if (startupDetail().includes('peer core daemon is already running')) {
          // The daemon lifetime lock can be held before the winner publishes readiness.
          return;
        }
        finishReject(new Error(
          `Peer Core daemon exited early (${code ?? signal ?? 'unknown'})${startupDetail()}`,
        ));
      });
    });
  }

  async function spawnDaemonAndInitialize() {
    const generation = ++childGeneration;
    const effectiveDataHome = resolveEffectivePeerDataHome(dataHome, env);
    const resolvedBinary = resolveBinary();
    validateMemoryWriter(resolvedBinary);
    const readCurrent = () => readPeerCoreDaemonDescriptor(effectiveDataHome);
    const existingDescriptor = readCurrent();

    if (existingDescriptor) {
      try {
        const initialized = await connectToDaemonDescriptor(existingDescriptor, generation, {
          handoff: { dataRoot: effectiveDataHome, readCurrent },
        });
        if (initialized) return initialized;
      } catch (err) {
        if (bundle) throw signed.blocked();
        if (err?.daemonHandoff || err?.code === 'memory_writer_floor_unsupported'
          || state === 'disposing' || state === 'disposed' || generation !== childGeneration) {
          throw err;
        }
        if (expectedServerVersion !== null) {
          const older = daemonVersionIsOlder(existingDescriptor.serverVersion, expectedServerVersion);
          if (err.code === CORE_SHUTTING_DOWN || err.code === 'peer_core_daemon_startup_disconnected') {
            if (!await waitForDaemonExit(existingDescriptor.pid, Date.now() + DAEMON_HANDOFF_TIMEOUT_MS)) {
              throw daemonDidNotExit(existingDescriptor, err);
            }
          } else if (older && err.code === 'peer_core_rpc_timeout') {
            await retireDaemon(existingDescriptor, effectiveDataHome, readCurrent, { cause: err });
          } else if (['ENOENT', 'ECONNREFUSED'].includes(err.code)) {
            // Older Unix daemons may close their listener before releasing leases.
            if (await isLegacyUnixDaemon(existingDescriptor)
              && !await waitForDaemonExit(existingDescriptor.pid, Date.now() + DAEMON_HANDOFF_TIMEOUT_MS)) {
              throw daemonDidNotExit(existingDescriptor, err);
            }
          } else {
            throw daemonHandoffError('peer_core_daemon_unavailable', 'Could not verify the running Peer Core daemon', err);
          }
        }
        logger?.info?.('[peer-core] daemon connection closed before readiness:', err?.message || err);
      }
    }

    if (state === 'disposing' || state === 'disposed') throw new Error('peer_core_disposed_during_startup');
    // Another Desktop may have completed the same handoff. Only attach to
    // a successor here, so one startup can never retire a second daemon.
    const successor = readCurrent();
    if (isNewDescriptor(successor, existingDescriptor)) {
      return await connectToDaemonDescriptor(successor, ++childGeneration);
    }
    const { descriptor, spawnedPid } = await spawnDaemonAndWait(
      resolvedBinary,
      effectiveDataHome,
      existingDescriptor,
    );
    if (state === 'disposing' || state === 'disposed' || generation !== childGeneration) {
      throw new Error('peer_core_disposed_during_startup');
    }
    return await connectToDaemonDescriptor(descriptor, ++childGeneration, {
      owned: descriptor.pid === spawnedPid,
    });
  }

  async function startInternal() {
    if (bundle || transport === 'daemon') {
      try {
        return await spawnDaemonAndInitialize();
      } catch (daemonErr) {
        if (bundle) {
          state = 'exited';
          if (cutoverError) throw cutoverError;
          bindingError = signed.blocked();
          throw bindingError;
        }
        if (cutoverError || daemonErr?.daemonHandoff || daemonErr?.code === 'memory_writer_floor_unsupported'
          || state === 'disposing' || state === 'disposed' || !fallbackToStdio) {
          if (state !== 'disposing' && state !== 'disposed') {
            state = 'exited';
          }
          throw daemonErr;
        }
        logger?.warn?.('[peer-core] daemon startup failed, falling back to --stdio:', daemonErr?.message || daemonErr);
        return await spawnStdioAndInitialize();
      }
    }
    return await spawnStdioAndInitialize();
  }

  async function start() {
    if (bindingError) throw bindingError;
    if (cutoverError) throw cutoverError;
    if (state === 'disposing' || state === 'disposed') {
      throw new Error('peer_core_disposed');
    }
    if (state === 'ready' && isChannelAlive()) {
      return {
        protocolVersion: PEER_CORE_PROTOCOL_VERSION,
        server: { name: 'peer-core', version: serverVersion },
        pid: activePid,
        memoryWriterGuard,
        capabilities: {
          registeredExternalCapabilities: [...registeredExternalCapabilities],
          ...(projectSessionCoordinationVersion === undefined ? {} : { projectSessionCoordinationVersion }),
        },
      };
    }
    if (startPromise) return startPromise;

    state = 'starting';
    startPromise = startInternal().finally(() => {
      startPromise = null;
    });
    return startPromise;
  }

  async function ensureStarted() {
    if (bindingError) throw bindingError;
    if (cutoverError) throw cutoverError;
    if (state === 'disposing' || state === 'disposed') {
      throw new Error('peer_core_disposed');
    }
    if (startPromise) {
      await startPromise;
      return status();
    }
    if (state === 'ready' && !isChannelAlive()) {
      state = 'exited';
      channel = null;
      activePid = null;
    }
    if (state === 'ready') {
      return status();
    }
    if (state === 'exited') {
      if (restartCount >= maxRestarts) {
        throw new Error(`peer_core_restart_limit_exceeded (${maxRestarts})`);
      }
      restartCount += 1;
    }
    await start();
    return status();
  }

  function reportReady() {
    try {
      onReady?.();
    } catch (error) {
      logger?.warn?.('[peer-core] readiness handler threw:', error?.message || error);
    }
  }

  function rejectBinding(target) {
    if (target && target === channel) {
      boundIdentity = null;
      bindingError = signed.blocked();
      target.socket.destroy();
      options.onBindingInvalid?.();
    }
    return Promise.reject(signed.blocked());
  }

  function request(method, params = {}, optionsArg = {}) {
    if (state !== 'ready' || !isChannelAlive()) {
      return Promise.reject(new Error(`Peer Core client is not ready (state=${state})`));
    }
    if (bundle) {
      try {
        const identity = bundle.resolve().identity;
        if (identity !== boundIdentity) {
          const target = channel;
          bundle.loaded(activePid, identity.nativeCdhash);
          return sendRequestOnChannel(target, 'core.rebindBundle', identity).then(reply => {
            if (target !== channel || reply?.boundCdhash !== identity.nativeCdhash) return rejectBinding(target);
            boundIdentity = identity;
            return sendRequestOnChannel(target, method, params, optionsArg);
          }, () => rejectBinding(target));
        }
      } catch { return rejectBinding(channel); }
    }
    return sendRequestOnChannel(channel, method, params, optionsArg);
  }

  function notify(method, params = {}) {
    if (state !== 'ready' || !isChannelAlive()) {
      return Promise.reject(new Error(`Peer Core client is not ready (state=${state})`));
    }
    return writeFrame(channel, {
      jsonrpc: '2.0',
      method,
      params,
    });
  }

  async function ping({ probeHost = false } = {}) {
    await ensureStarted();
    return request('core.ping', { probeHost });
  }

  async function listCapabilities() {
    await ensureStarted();
    return request('core.capabilities.list', {});
  }

  function isReady() {
    return state === 'ready' && isChannelAlive();
  }

  function status() {
    const alive = isChannelAlive();
    return {
      state,
      transport: activeTransport,
      endpoint: activeEndpoint,
      ownedDaemon,
      pid: alive ? activePid : null,
      protocolVersion: PEER_CORE_PROTOCOL_VERSION,
      serverVersion,
      restartCount,
      registeredExternalCapabilities: [...registeredExternalCapabilities],
      projectSessionCoordinationVersion: state === 'ready' ? projectSessionCoordinationVersion : undefined,
    };
  }

  function waitForExit(timeoutMs, checkGone) {
    if (checkGone()) return Promise.resolve(true);
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        resolve(checkGone());
      }, timeoutMs);
      timer.unref?.();
      exitWaiters.push(() => {
        clearTimeout(timer);
        resolve(true);
      });
    });
  }

  async function dispose({ shutdownDaemon = shutdownDaemonOnDispose, timeoutMs = shutdownTimeoutMs } = {}) {
    if (state === 'disposed') return false;
    if (disposePromise) return disposePromise;

    disposePromise = (async () => {
      state = 'disposing';
      if (startPromise) {
        try {
          await startPromise;
        } catch {
          // Startup failures clean up themselves.
        }
      }
      const targetChannel = channel;
      if (targetChannel && isChannelAlive(targetChannel)) {
        if (targetChannel.kind === 'daemon') {
          let shutdownResult = null;
          const deadline = Date.now() + timeoutMs;
          const shutdownParams = shutdownDaemon
            ? { shutdownDaemon: true }
            : { shutdownIfLast: ownedDaemon };
          try {
            shutdownResult = await sendRequestOnChannel(
              targetChannel,
              'core.shutdown',
              shutdownParams,
              { timeoutMs },
            );
          } catch {
            // Ignore shutdown RPC failure during socket teardown.
          }
          try {
            targetChannel.socket.end();
          } catch {
            // Ignore socket end failures.
          }
          if (shutdownResult?.daemonShutdown || shutdownDaemon) {
            const exited = await waitForDaemonExit(targetChannel.descriptor.pid, deadline);
            if (!exited) logger?.warn?.('[peer-core] daemon shutdown did not finish before the deadline');
          }
          try {
            if (!targetChannel.socket.destroyed) {
              targetChannel.socket.destroy();
            }
          } catch {
            // Ignore socket destroy failures.
          }
        } else {
          const targetChild = targetChannel.child;
          try {
            await sendRequestOnChannel(targetChannel, 'core.shutdown', {}, {
              timeoutMs: shutdownTimeoutMs,
            });
          } catch {
            // Proceed with stdin close + signal escalation if clean shutdown fails.
          }
          try {
            targetChild.stdin?.end();
          } catch {
            // Ignore stdin end failures.
          }
          const exitedCleanly = await waitForExit(shutdownTimeoutMs, () => !isChildAlive(targetChild));
          if (!exitedCleanly && isChildAlive(targetChild)) {
            try {
              targetChild.kill('SIGTERM');
            } catch {
              // Ignore SIGTERM failure.
            }
            const exitedOnTerm = await waitForExit(FORCE_KILL_GRACE_MS, () => !isChildAlive(targetChild));
            if (!exitedOnTerm && isChildAlive(targetChild)) {
              try {
                targetChild.kill('SIGKILL');
              } catch {
                // Ignore SIGKILL failure.
              }
              await waitForExit(FORCE_KILL_GRACE_MS, () => !isChildAlive(targetChild));
            }
          }
        }
      }
      rejectAllPending('Peer Core client disposed');
      channel = null;
      activePid = null;
      state = 'disposed';
      return true;
    })();

    return disposePromise;
  }

  return Object.freeze({
    start,
    ensureStarted,
    frameStats: () => channel?.reader?.stats,
    isReady,
    ping,
    listCapabilities,
    request,
    notify,
    status,
    dispose,
  });
}
