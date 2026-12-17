import assert from 'node:assert/strict';
import workerSource from './signed-helper-worker.cjs';
import signed from './signed-bundle.cjs';
import { execFile, execFileSync, spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { chmodSync, copyFileSync, existsSync, linkSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import {
  PEER_CORE_PROTOCOL_VERSION,
  createPeerCoreClient,
  isPeerCoreClassicEnabled,
  isPeerCoreDaemonEnabled,
  readPeerCoreDaemonDescriptor,
  resolvePeerCoreBinaryPath,
} from './peer-core-client.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');

function resolveTestBinary() {
  const filename = process.platform === 'win32' ? 'peer-native.exe' : 'peer-native';
  const candidates = [
    process.env.PEER_CORE_BINARY_PATH?.trim(),
    path.join(REPO_ROOT, 'target/debug', filename),
    path.join(REPO_ROOT, 'target/release', filename),
  ].filter(Boolean);
  const found = candidates.find((candidate) => existsSync(candidate));
  assert.ok(found, `Expected built peer-native binary in one of: ${candidates.join(', ')}`);
  return found;
}

function makeTempDataHome() {
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-core-client-test-'));
  return {
    dir,
    cleanup: () => rmSync(dir, { recursive: true, force: true }),
  };
}

const STDERR_BURST_BYTES = 4 * 1024 * 1024;
const daemonStderrFixture = String.raw`
  import { writeFileSync } from 'node:fs';
  import net from 'node:net';
  import path from 'node:path';
  import { createInterface } from 'node:readline';

  const [mode, endpoint, burstBytes] = process.argv.slice(1);
  if (mode !== 'ready') {
    const tail = 'x'.repeat(5000) + 'startup failure';
    process.stderr.write(tail, () => {
      if (mode === 'early-exit') process.exit(17);
    });
    setTimeout(() => process.exit(17), 15_000);
  } else {
    const server = net.createServer(socket => {
      createInterface({ input: socket }).on('line', async line => {
        const request = JSON.parse(line);
        const result = { ok: true, pid: process.pid, protocolVersion: 1 };
        if (request.method === 'core.ping') {
          // Reply only once every byte has been written to the real stderr pipe.
          const chunk = Buffer.alloc(64 * 1024, 0x78);
          result.bytes = 0;
          try {
            while (result.bytes < Number(burstBytes)) {
              await new Promise((resolve, reject) => process.stderr.write(chunk, error => {
                if (error) reject(error);
                else resolve();
              }));
              result.bytes += chunk.length;
            }
          } catch (error) {
            result.error = error.code;
          }
        }
        socket.write(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }) + '\n');
      });
    });
    const descriptor = { version: 1, endpoint, authToken: 'fixture', pid: process.pid };
    server.listen(endpoint, () => {
      writeFileSync(path.join(process.env.PEER_AGENT_HOME, 'core-daemon.json'), JSON.stringify(descriptor));
      process.stdout.write(JSON.stringify({ ok: true, daemon: true }) + '\n');
    });
    process.stdout.on('error', () => {});
    process.stderr.on('error', () => {});
    // Upper bound for the fixture if the test process dies before cleanup.
    setTimeout(() => process.exit(0), 15_000).unref();
  }
`;

function fixtureDaemonArgs(mode, endpoint) {
  return ['--input-type=module', '--eval', daemonStderrFixture, mode, endpoint, String(STDERR_BURST_BYTES)];
}

function fixtureDaemonEndpoint(home) {
  return process.platform === 'win32' ? `\\\\.\\pipe\\peer-stderr-${randomUUID()}` : path.join(home, 'c.sock');
}

const releaseVersion = readFileSync(path.join(REPO_ROOT, 'VERSION'), 'utf8').trim();
const olderVersion = '0.1.0-rc.48';
const newerVersion = '999.0.0';
const legacyDaemonFixture = String.raw`
  const { writeFileSync } = require('node:fs');
  const net = require('node:net');
  const { createInterface } = require('node:readline');
  const options = JSON.parse(process.env.PEER_TEST_DAEMON);
  const authToken = 'isolated-upgrade-test';
  const sockets = new Set();
  const server = net.createServer(socket => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    createInterface({ input: socket }).on('line', line => {
      const { method, id, params } = JSON.parse(line);
      const reply = (data, callback) => socket.write(JSON.stringify({ jsonrpc: '2.0', id, ...data }) + '\n', callback);
      if (method === 'core.initialize') {
        if (options.hangInitialize) return;
        if (params.authToken !== authToken) {
          reply({ error: { code: -32005, message: 'unauthorized' } });
          return;
        }
        const result = { protocolVersion: 1, pid: process.pid, server: { version: options.serverVersion } };
        if (options.attest) result.boundCdhash = params.bundle.nativeCdhash;
        if (options.startupFrames) {
          const frames = [
            { id, result },
            { method: 'core.test.notification', params: { ready: true } },
            { id: 'fixture-host-ping', method: 'host.ping', params: {} },
          ];
          if (options.cancelReverse) frames.push({ method: '$/cancelRequest', params: { id: 'fixture-host-ping' } });
          socket.write(frames.map(frame => JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n').join(''));
        } else {
          reply({ result });
        }
      } else if (method === 'core.rebindBundle') {
        reply({ result: { boundCdhash: params.executable.endsWith('Renamed.app') ? params.nativeCdhash : 'wrong' } });
      } else if (id === 'fixture-host-ping' && options.cancelReverse) {
        writeFileSync('late-reply', 'received');
      } else if (method === 'core.ping' && options.cancelReverse) {
        reply({ result: { ok: true } });
      } else if (method === 'core.shutdown') {
        writeFileSync('shutdown-request', 'received');
        if (options.hangShutdown) return;
        if (options.refuseShutdown) {
          reply({ error: { code: -32005, message: 'shutdown refused' } });
          return;
        }
        if (!options.shutdownRpc) {
          reply({ error: { code: -32601, message: 'Method not found' } });
          return;
        }
        reply({ result: { daemonShutdown: true } }, () => stop('core.shutdown'));
      }
    });
  });
  function stop(via) {
    if (!process.connected) return;
    writeFileSync('stopped', via);
    for (const socket of sockets) socket.destroy();
    server.close();
    // Leave the descriptor behind to exercise native stale-artifact recovery.
    process.disconnect();
  }
  process.on('SIGTERM', () => stop('SIGTERM'));
  server.listen(options.endpoint, () => {
    writeFileSync('core-daemon.json', JSON.stringify({
      version: 1,
      pid: process.pid,
      endpoint: options.endpoint,
      transport: process.platform === 'win32' ? 'named_pipe' : 'unix',
      authToken,
      serverVersion: options.descriptorVersion,
      startedAt: new Date().toISOString(),
    }));
    process.send('ready');
  });
`;

async function startLegacyFixture(t, { dir: home, cleanup }, {
  descriptorVersion = olderVersion,
  serverVersion = descriptorVersion,
  shutdownRpc = false,
  attest = false,
  hangInitialize = false,
  hangShutdown = false,
  refuseShutdown = false,
  startupFrames = false,
  cancelReverse = false,
  forceNativeName = false,
} = {}) {
  let child;
  let exited;
  t.after(async () => {
    try {
      if (child && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
      await exited;
    } finally {
      // Windows holds the fixture's working directory open until it exits.
      cleanup();
    }
  });
  writeFileSync(path.join(home, 'core'), legacyDaemonFixture);
  const binary = forceNativeName ? path.join(home, 'peer-native') : process.execPath;
  if (forceNativeName) {
    try {
      linkSync(realpathSync(process.execPath), binary);
    } catch {
      copyFileSync(process.execPath, binary);
      chmodSync(binary, 0o700);
    }
  }
  child = spawn(binary, ['core', '--daemon'], {
    cwd: home,
    stdio: ['ignore', 'ignore', 'inherit', 'ipc'],
    windowsHide: true,
    env: {
      ...process.env,
      PEER_AGENT_HOME: home,
      PEER_TEST_DAEMON: JSON.stringify({
        endpoint: fixtureDaemonEndpoint(home),
        descriptorVersion,
        serverVersion,
        shutdownRpc,
        attest,
        hangInitialize,
        hangShutdown,
        refuseShutdown,
        startupFrames,
        cancelReverse,
      }),
    },
  });
  exited = once(child, 'exit');
  const ready = await Promise.race([once(child, 'message').then(([msg]) => msg), exited.then(() => 'exited')]);
  assert.equal(ready, 'ready');
  return { child, exited };
}

function upgradeClient(home, options = {}) {
  return createPeerCoreClient({
    binaryPath: resolveTestBinary(),
    transport: 'daemon',
    dataHome: home,
    expectedServerVersion: releaseVersion,
    logger: {},
    ...options,
  });
}

test('daemon upgrade replaces an older process once and shares the successor across concurrent startups', { timeout: 25_000 }, async (t) => {
  const home = makeTempDataHome();
  // Windows rc.48 uses the shutdown RPC. Unix also exercises the compatibility
  // path against a process that reports MethodNotFound.
  const windows = process.platform === 'win32';
  const older = await startLegacyFixture(t, home, { shutdownRpc: windows, forceNativeName: !windows });
  const clientA = upgradeClient(home.dir);
  const clientB = upgradeClient(home.dir);
  try {
    const [first, second] = await Promise.all([clientA.start(), clientB.start()]);
    assert.equal(first.server.version, releaseVersion);
    assert.equal(second.pid, first.pid);
    assert.notEqual(first.pid, older.child.pid);
    assert.deepEqual(await older.exited, [0, null], 'the older process drained and exited normally');
    assert.equal(readFileSync(path.join(home.dir, 'stopped'), 'utf8'), windows ? 'core.shutdown' : 'SIGTERM');
    assert.equal(readPeerCoreDaemonDescriptor(home.dir).pid, first.pid);
  } finally {
    await clientA.dispose();
    await clientB.dispose({ shutdownDaemon: true });
  }
});

test('daemon upgrade recovers an older Unix daemon with an unresponsive handshake', { skip: process.platform === 'win32', timeout: 20_000 }, async (t) => {
  const home = makeTempDataHome();
  const old = await startLegacyFixture(t, home, { forceNativeName: true, hangInitialize: true });
  const client = upgradeClient(home.dir, { daemonConnectTimeoutMs: 300 });
  try {
    assert.equal((await client.start()).server.version, releaseVersion);
    assert.deepEqual(await old.exited, [0, null]);
    assert.equal(readFileSync(path.join(home.dir, 'stopped'), 'utf8'), 'SIGTERM');
  } finally {
    await client.dispose({ shutdownDaemon: true });
  }
});

test('daemon upgrade preserves a newer daemon and rejects handshake version drift', { timeout: 10_000 }, async (t) => {
  for (const descriptorVersion of [newerVersion, releaseVersion, olderVersion]) {
    const home = makeTempDataHome();
    await t.test('descriptor advertises ' + descriptorVersion, async (item) => {
      const daemon = await startLegacyFixture(item, home, {
        descriptorVersion, serverVersion: newerVersion, startupFrames: true,
      });
      const delivered = [];
      const client = upgradeClient(home.dir, {
        fallbackToStdio: true,
        spawnImpl: () => assert.fail('must leave the existing daemon running'),
        onNotification: () => delivered.push('notification'),
        hostHandlers: { 'host.ping': () => delivered.push('host.ping') },
      });
      await assert.rejects(client.start(), { code: 'peer_core_version_mismatch' });
      assert.deepEqual(delivered, []);
      assert.equal(daemon.child.exitCode, null);
      assert.equal(daemon.child.signalCode, null);
      assert.equal(existsSync(path.join(home.dir, 'stopped')), false);
      await client.dispose();
    });
  }
});

test('daemon upgrade replays frames received in the same read as the verified initialize reply', { timeout: 10_000 }, async (t) => {
  const home = makeTempDataHome();
  await startLegacyFixture(t, home, {
    descriptorVersion: releaseVersion, startupFrames: true, shutdownRpc: true,
  });
  const delivered = [];
  const client = upgradeClient(home.dir, {
    onNotification: (method, params) => delivered.push([method, params]),
    hostHandlers: {
      'host.ping': (params) => delivered.push(['host.ping', params]),
    },
  });
  try {
    assert.equal((await client.start()).server.version, releaseVersion);
    assert.deepEqual(delivered, [
      ['core.test.notification', { ready: true }],
      ['host.ping', {}],
    ]);
  } finally {
    await client.dispose({ shutdownDaemon: true });
  }
});

test('reverse cancellation aborts the active handler and suppresses its late result', { timeout: 10_000 }, async (t) => {
  const home = makeTempDataHome();
  await startLegacyFixture(t, home, {
    descriptorVersion: releaseVersion, startupFrames: true, cancelReverse: true, shutdownRpc: true,
  });
  let signal;
  const finished = Promise.withResolvers();
  const client = upgradeClient(home.dir, {
    hostHandlers: {
      'host.ping': async (_params, context) => {
        signal = context.signal;
        await once(signal, 'abort');
        finished.resolve();
        return 'late';
      },
    },
  });
  try {
    await client.start();
    await finished.promise;
    assert.equal(signal.aborted, true);
    await client.ping(); // The fixture has consumed all preceding response frames.
    assert.equal(existsSync(path.join(home.dir, 'late-reply')), false);
  } finally {
    await client.dispose({ shutdownDaemon: true });
  }
});

test('daemon upgrade never signals a stale descriptor PID belonging to another process', { timeout: 10_000 }, async (t) => {
  const home = makeTempDataHome();
  t.after(home.cleanup);
  const unrelated = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 20_000)'], { windowsHide: true });
  const exited = once(unrelated, 'exit');
  t.after(async () => {
    if (unrelated.exitCode === null && unrelated.signalCode === null) unrelated.kill();
    await exited;
  });
  writeFileSync(path.join(home.dir, 'core-daemon.json'), JSON.stringify({
    version: 1,
    transport: process.platform === 'win32' ? 'named_pipe' : 'unix',
    pid: unrelated.pid,
    authToken: 'expired-token',
    endpoint: fixtureDaemonEndpoint(home.dir),
    serverVersion: olderVersion,
    startedAt: new Date().toISOString(),
  }));
  const client = upgradeClient(home.dir);
  try {
    assert.equal((await client.start()).server.version, releaseVersion);
    assert.doesNotThrow(() => process.kill(unrelated.pid, 0));
  } finally {
    await client.dispose({ shutdownDaemon: true });
  }
});

test('daemon upgrade respects an explicit shutdown refusal', { timeout: 10_000 }, async (t) => {
  const home = makeTempDataHome();
  const older = await startLegacyFixture(t, home, {
    refuseShutdown: true,
    forceNativeName: process.platform !== 'win32',
  });
  const client = upgradeClient(home.dir);
  await assert.rejects(client.start(), { code: 'peer_core_daemon_shutdown_refused' });
  assert.doesNotThrow(() => process.kill(older.child.pid, 0));
  assert.equal(existsSync(path.join(home.dir, 'stopped')), false);
  await client.dispose();
});

test('daemon upgrade can reuse an exact match and forces an authenticated stop before installing', { timeout: 10_000 }, async () => {
  const home = makeTempDataHome();
  const owner = upgradeClient(home.dir);
  const installer = upgradeClient(home.dir, {
    spawnImpl: () => assert.fail('must reuse the same version'),
  });
  try {
    const first = await owner.start();
    const second = await installer.start();
    assert.equal(first.pid, second.pid);
    assert.equal(installer.status().ownedDaemon, false);
    await installer.dispose({ shutdownDaemon: true, timeoutMs: 2500 });
    assert.throws(() => process.kill(second.pid, 0), { code: 'ESRCH' });
    assert.equal(readPeerCoreDaemonDescriptor(home.dir), null);
  } finally {
    await installer.dispose();
    await owner.dispose({ shutdownDaemon: true });
    home.cleanup();
  }
});

test('daemon upgrade bounds the installer wait when the active daemon ignores shutdown', { timeout: 8_000 }, async (t) => {
  const home = makeTempDataHome();
  const daemon = await startLegacyFixture(t, home, {
    descriptorVersion: releaseVersion,
    hangShutdown: true,
  });
  const client = upgradeClient(home.dir);
  await client.start();
  const start = performance.now();
  await client.dispose({ shutdownDaemon: true, timeoutMs: 50 });
  assert.ok(performance.now() - start < 1_000);
  assert.equal(client.status().state, 'disposed');
  assert.doesNotThrow(() => process.kill(daemon.child.pid, 0));
});

test('daemon upgrade hands a workspace lease from native rc.48 to the current binary', {
  skip: !process.env.PEER_CORE_RC48_BINARY_PATH,
  timeout: 20_000,
}, async (t) => {
  const home = makeTempDataHome();
  const children = [];
  const spawnOwnedFixture = (binary, args, options) => {
    const child = spawn(binary, args, options);
    children.push(child);
    return child;
  };
  const oldCore = upgradeClient(home.dir, {
    binaryPath: process.env.PEER_CORE_RC48_BINARY_PATH,
    expectedServerVersion: olderVersion,
    spawnImpl: spawnOwnedFixture,
  });
  const newCore = upgradeClient(home.dir, { spawnImpl: spawnOwnedFixture });
  try {
    const workspace = path.join(home.dir, 'workspace');
    mkdirSync(workspace);
    const previous = await oldCore.start();
    const project = await oldCore.request('project.bot.create', {
      workspacePath: workspace,
      startFamiliarize: false,
    });
    const workspaceId = project.profile.workspaceId;
    const leasePath = path.join(home.dir, 'project-runtime', workspaceId, 'host.lease');
    const oldHost = await oldCore.request('project.bot.hostConfigure', { enabled: true });
    assert.ok(oldHost.ownedWorkspaces.includes(workspaceId));
    assert.equal(JSON.parse(readFileSync(leasePath, 'utf8')).pid, previous.pid);

    const successor = await newCore.start();
    assert.equal(successor.server.version, releaseVersion);
    assert.notEqual(successor.pid, previous.pid);
    assert.throws(() => process.kill(previous.pid, 0), { code: 'ESRCH' });
    const newHost = await newCore.request('project.bot.hostConfigure', { enabled: true });
    assert.ok(newHost.ownedWorkspaces.includes(workspaceId));
    assert.equal(JSON.parse(readFileSync(leasePath, 'utf8')).pid, successor.pid);
    t.diagnostic(`Workspace handed off from ${previous.server.version} PID ${previous.pid} to ${successor.server.version} PID ${successor.pid}`);
  } finally {
    await oldCore.dispose({ shutdownDaemon: true });
    await newCore.dispose({ shutdownDaemon: true });
    for (const child of children) {
      if (!child.pid || child.exitCode !== null || child.signalCode !== null) continue;
      const exited = once(child, 'exit');
      child.ref();
      child.kill('SIGKILL');
      await exited;
    }
    home.cleanup();
  }
});

test('daemon stderr drains a multi-megabyte burst after readiness', { timeout: 10_000 }, async () => {
  const home = makeTempDataHome();
  let daemon;
  const client = createPeerCoreClient({
    binaryPath: process.execPath,
    dataHome: home.dir,
    transport: 'daemon',
    requestTimeoutMs: 5_000,
    logger: {},
    spawnImpl(binary, args, options) {
      assert.deepEqual(args, ['core', '--daemon']);
      daemon = spawn(binary, fixtureDaemonArgs('ready', fixtureDaemonEndpoint(home.dir)), options);
      return daemon;
    },
  });
  try {
    await client.start();
    const result = await client.ping();
    assert.equal(result.error, undefined);
    assert.equal(result.bytes, STDERR_BURST_BYTES);
    assert.equal(daemon.stderr.readableFlowing, true);
    assert.ok(daemon.stderr.readableLength <= daemon.stderr.readableHighWaterMark);
    assert.equal(daemon.stderr.destroyed, false);
    assert.equal((await client.ping()).bytes, STDERR_BURST_BYTES);
  } finally {
    await client.dispose();
    if (daemon?.exitCode === null && daemon.signalCode === null) {
      const closed = once(daemon, 'close');
      daemon.ref();
      daemon.kill();
      await closed;
    }
    home.cleanup();
  }
});

test('daemon stderr drain lets the launcher exit while the daemon survives', { timeout: 10_000 }, async () => {
  const home = makeTempDataHome();
  const launch = `
    import { spawn } from 'node:child_process';
    import { createPeerCoreClient } from ${JSON.stringify(new URL('./peer-core-client.mjs', import.meta.url).href)};
    const [dataHome, ...args] = process.argv.slice(1);
    const client = createPeerCoreClient({
      binaryPath: process.execPath, dataHome, transport: 'daemon', logger: {},
      spawnImpl(binary, _args, options) { return spawn(binary, args, options); },
    });
    await client.start();
    await client.dispose();
  `;
  try {
    await promisify(execFile)(process.execPath, [
      '--input-type=module', '--eval', launch, home.dir,
      ...fixtureDaemonArgs('ready', fixtureDaemonEndpoint(home.dir)),
    ], { timeout: 8_000, windowsHide: true });
    const daemon = readPeerCoreDaemonDescriptor(home.dir);
    assert.ok(daemon, 'launcher exits without stopping the daemon');
    assert.doesNotThrow(() => process.kill(daemon.pid, 0));
  } finally {
    const daemon = readPeerCoreDaemonDescriptor(home.dir);
    if (daemon) process.kill(daemon.pid);
    home.cleanup();
  }
});

test('daemon stderr retains the last 2 KiB on early exit and stdio fallback still logs', async () => {
  const home = makeTempDataHome();
  const messages = [];
  const attempts = [];
  const client = createPeerCoreClient({
    binaryPath: resolveTestBinary(),
    dataHome: home.dir,
    transport: 'daemon',
    fallbackToStdio: true,
    logger: { warn: (...args) => messages.push(args) },
    spawnImpl(binary, args, options) {
      attempts.push(args[1]);
      if (args[1] === '--daemon') {
        return spawn(process.execPath, fixtureDaemonArgs('early-exit', 'unused'), options);
      }
      const child = spawn(binary, args, options);
      // A diagnostic line flowing through the stdio reader after fallback.
      child.once('spawn', () => child.stderr.emit('data', Buffer.from('stdio diagnostic\n')));
      return child;
    },
  });
  try {
    await client.start();
    assert.deepEqual(attempts, ['--daemon', '--stdio']);
    assert.equal(client.status().transport, 'stdio');
    const startupDetail = messages[0][1].match(/daemon exited early \(17\): (.*)$/u)?.[1];
    assert.equal(Buffer.byteLength(startupDetail), 2048);
    assert.ok(startupDetail.endsWith('startup failure'));
    assert.deepEqual(messages[1], ['[peer-core:stderr]', 'stdio diagnostic']);
  } finally {
    await client.dispose();
    home.cleanup();
  }
});

test('daemon stderr retains startup diagnostics on readiness timeout', { timeout: 10_000 }, async () => {
  const home = makeTempDataHome();
  let daemon;
  const client = createPeerCoreClient({
    binaryPath: process.execPath,
    dataHome: home.dir,
    transport: 'daemon',
    daemonReadyTimeoutMs: 2_000,
    logger: {},
    spawnImpl(binary, _args, options) {
      daemon = spawn(binary, fixtureDaemonArgs('timeout', 'unused'), options);
      return daemon;
    },
  });
  try {
    await assert.rejects(client.start(), error => {
      const detail = error.message.match(/failed to become ready within 2000ms: (.*)$/u)?.[1];
      assert.equal(Buffer.byteLength(detail), 2048);
      assert.ok(detail.endsWith('startup failure'));
      return true;
    });
  } finally {
    await client.dispose();
    if (daemon?.exitCode === null && daemon.signalCode === null) {
      const closed = once(daemon, 'close');
      daemon.ref();
      daemon.kill();
      await closed;
    }
    home.cleanup();
  }
});

test('isPeerCoreClassicEnabled defaults on and respects explicit kill-switch env vars', () => {
  assert.equal(isPeerCoreClassicEnabled({}), true);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_CLASSIC: '0' }), false);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_CLASSIC: 'false' }), false);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_CLASSIC: 'off' }), false);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_ENGINE: 'ts' }), false);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_ENGINE: 'node' }), false);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_ENGINE: 'legacy' }), false);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_CLASSIC: '1' }), true);
  assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_ENGINE: 'rust' }), true);
  assert.throws(
    () => resolvePeerCoreBinaryPath({
      explicitPath: path.join(tmpdir(), 'nonexistent-peer-native-bin-12345'),
    }),
    (error) => error.code === 'peer_core_binary_not_found',
  );
});

test('connects to real peer core --stdio, registers external capabilities, and lists them', async () => {
  const home = makeTempDataHome();
  const binaryPath = resolveTestBinary();
  const client = createPeerCoreClient({
    binaryPath,
    dataHome: home.dir,
    transport: isPeerCoreDaemonEnabled({ PEER_CORE_DAEMON: '0' }) ? 'daemon' : 'stdio',
    clientInfo: { name: 'peer-desktop-test', version: '0.1.0-test' },
    externalCapabilities: [
      {
        alias: 'browser_open',
        capabilityId: 'local.web.control.open',
        manifest: { capabilityId: 'local.web.control.open', description: 'Open browser view' },
      },
      {
        alias: 'desktop_preview',
        capabilityId: 'local.preview.capture',
        manifest: { capabilityId: 'local.preview.capture', description: 'Capture preview' },
      },
    ],
    logger: { info() {}, warn() {}, error() {} },
  });

  try {
    const init = await client.start();
    assert.equal(init.protocolVersion, PEER_CORE_PROTOCOL_VERSION);
    assert.equal(init.server.name, 'peer-core');
    assert.equal(init.capabilities.projectSessionCoordinationVersion, 1);
    assert.equal(client.status().projectSessionCoordinationVersion, 1);
    assert.deepEqual(
      init.capabilities.registeredExternalCapabilities,
      ['browser_open', 'desktop_preview'],
    );

    const status = client.status();
    assert.equal(status.state, 'ready');
    assert.ok(Number.isInteger(status.pid) && status.pid > 0);
    assert.equal(status.restartCount, 0);

    const caps = await client.listCapabilities();
    assert.deepEqual(caps.domains, [
      'core',
      'classic.chat',
      'classic.goal',
      'classic.conversations',
      'classic.usage',
      'classic.skills',
      'routine',
      'group.chat',
      'classic.mcp',
      'classic.llm',
      'project.memory',
      'project.objectives',
      'project.profile',
      'project.access',
      'project.bot',
      'project.matter',
    ]);
    assert.equal(caps.externalCapabilities.length, 2);
    assert.equal(caps.externalCapabilities[1].capabilityId, 'local.preview.capture');
  } finally {
    await client.dispose();
    home.cleanup();
  }
});

test('supports bidirectional host.ping roundtrip via core.ping probeHost', async () => {
  const home = makeTempDataHome();
  const binaryPath = resolveTestBinary();
  let hostPingCalls = 0;

  const client = createPeerCoreClient({
    binaryPath,
    dataHome: home.dir,
    hostHandlers: {
      'host.ping': () => {
        hostPingCalls += 1;
        return { ok: true, surface: 'desktop-node-host', count: hostPingCalls };
      },
    },
    logger: { info() {}, warn() {}, error() {} },
  });

  try {
    await client.start();
    const pong = await client.ping({ probeHost: true });
    assert.equal(pong.ok, true);
    assert.equal(hostPingCalls, 1);
    assert.deepEqual(pong.hostProbe, {
      ok: true,
      surface: 'desktop-node-host',
      count: 1,
    });
  } finally {
    await client.dispose();
    home.cleanup();
  }
});

test('recovers and respawns transparently after unexpected child termination', async () => {
  const home = makeTempDataHome();
  const binaryPath = resolveTestBinary();
  let exitEvents = [];
  let resolveExit;
  const exitPromise = new Promise((resolve) => {
    resolveExit = resolve;
  });

  const client = createPeerCoreClient({
    binaryPath,
    dataHome: home.dir,
    onUnexpectedExit: (info) => {
      exitEvents.push(info);
      resolveExit(info);
    },
    logger: { info() {}, warn() {}, error() {} },
  });

  try {
    await client.start();
    const firstPid = client.status().pid;
    assert.ok(firstPid > 0);

    process.kill(firstPid, 'SIGKILL');
    await exitPromise;

    assert.equal(exitEvents.length, 1);
    assert.equal(client.status().state, 'exited');

    const pong = await client.ping();
    assert.equal(pong.ok, true);
    const recoveredStatus = client.status();
    assert.equal(recoveredStatus.state, 'ready');
    assert.equal(recoveredStatus.restartCount, 1);
    assert.notEqual(recoveredStatus.pid, firstPid);
  } finally {
    await client.dispose();
    home.cleanup();
  }
});

test('graceful dispose shuts down cleanly and rejects subsequent start or request', async () => {
  const home = makeTempDataHome();
  const binaryPath = resolveTestBinary();
  let unexpectedExitCalled = false;

  const client = createPeerCoreClient({
    binaryPath,
    dataHome: home.dir,
    onUnexpectedExit: () => {
      unexpectedExitCalled = true;
    },
    logger: { info() {}, warn() {}, error() {} },
  });

  try {
    await client.start();
    assert.equal(await client.dispose(), true);
    assert.equal(await client.dispose(), false);
    assert.equal(unexpectedExitCalled, false);
    assert.equal(client.status().state, 'disposed');

    await assert.rejects(client.start(), /peer_core_disposed/);
    await assert.rejects(client.request('core.ping', {}), /not ready|disposed/);
  } finally {
    home.cleanup();
  }
});

test('isPeerCoreDaemonEnabled defaults on and respects PEER_CORE_DAEMON kill-switch', () => {
  assert.equal(isPeerCoreDaemonEnabled({}), true);
  assert.equal(isPeerCoreDaemonEnabled({ PEER_CORE_DAEMON: '0' }), false);
  assert.equal(isPeerCoreDaemonEnabled({ PEER_CORE_DAEMON: 'false' }), false);
  assert.equal(isPeerCoreDaemonEnabled({ PEER_CORE_DAEMON: 'off' }), false);
  assert.equal(isPeerCoreDaemonEnabled({ PEER_CORE_DAEMON: '1' }), true);
  assert.equal(isPeerCoreDaemonEnabled({ PEER_CORE_DAEMON: 'true' }), true);
});

test('daemon transport shares one PID with a second client and peer bots --json, and shuts down cleanly via shutdownIfLast / core stop', async () => {
  const home = makeTempDataHome();
  const binaryPath = resolveTestBinary();

  const client1 = createPeerCoreClient({
    binaryPath,
    dataHome: home.dir,
    transport: 'daemon',
    clientInfo: { name: 'peer-desktop-1', version: '0.1.0-test' },
    logger: { info() {}, warn() {}, error() {} },
  });
  const client2 = createPeerCoreClient({
    binaryPath,
    dataHome: home.dir,
    transport: 'daemon',
    clientInfo: { name: 'peer-desktop-2', version: '0.1.0-test' },
    logger: { info() {}, warn() {}, error() {} },
  });

  let daemonEndpoint = null;
  try {
    const init1 = await client1.start();
    const st1 = client1.status();
    assert.equal(st1.state, 'ready');
    assert.equal(st1.transport, 'daemon');
    assert.equal(st1.ownedDaemon, true);
    assert.equal(st1.pid, init1.pid);
    assert.ok(st1.endpoint);
    daemonEndpoint = st1.endpoint;

    const descPath = path.join(home.dir, 'core-daemon.json');
    const descriptor = readPeerCoreDaemonDescriptor(home.dir);
    assert.ok(descriptor, 'expected core-daemon.json descriptor');
    assert.equal(descriptor.pid, st1.pid);
    if (process.platform !== 'win32') {
      assert.equal(statSync(descPath).mode & 0o777, 0o600);
      assert.equal(statSync(daemonEndpoint).mode & 0o777, 0o600);
    }

    await client2.start();
    const st2 = client2.status();
    assert.equal(st2.transport, 'daemon');
    assert.equal(st2.ownedDaemon, false);
    assert.equal(st2.pid, st1.pid);

    const status2 = await client2.request('core.daemon.status', {});
    assert.equal(status2.daemon, true);
    assert.equal(status2.connectedClients, 2);
    assert.equal(status2.initializedClients, 2);

    const botsStdout = execFileSync(binaryPath, ['bots', '--json'], {
      env: { ...process.env, PEER_AGENT_HOME: home.dir },
      encoding: 'utf8',
    });
    const parsedBots = JSON.parse(botsStdout.trim());
    assert.ok(Array.isArray(parsedBots));

    // client1 was owner (shutdownIfLast: true), but client2 is still connected -> daemon stays alive.
    await client1.dispose();
    // The shutdown reply precedes EOF and unregister_client on the server.
    // A request on the other socket can overtake that final cleanup.
    const deadline = performance.now() + 1000;
    let statusAfter1 = await client2.request('core.daemon.status', {});
    while (statusAfter1.connectedClients > 1 && performance.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 10));
      statusAfter1 = await client2.request('core.daemon.status', {});
    }
    assert.equal(statusAfter1.connectedClients, 1);
    assert.equal(statusAfter1.initializedClients, 1);
    assert.equal(client2.status().pid, st1.pid);
    const pong2 = await client2.ping();
    assert.equal(pong2.ok, true);

    // client2 has ownedDaemon=false -> daemon stays running after client2 disconnects until `core stop`.
    await client2.dispose();
    assert.ok(existsSync(descPath), 'daemon descriptor should remain until core stop');

    execFileSync(binaryPath, ['core', 'stop'], {
      env: { ...process.env, PEER_AGENT_HOME: home.dir },
      encoding: 'utf8',
    });
    assert.equal(existsSync(descPath), false, 'core-daemon.json should be removed after core stop');
    if (process.platform !== 'win32') {
      assert.equal(existsSync(daemonEndpoint), false, 'unix socket should be removed after core stop');
    }

    // Also verify single-owner auto-shutdown via shutdownIfLast on dispose().
    const solo = createPeerCoreClient({
      binaryPath,
      dataHome: home.dir,
      transport: 'daemon',
      clientInfo: { name: 'peer-desktop-solo', version: '0.1.0-test' },
      logger: { info() {}, warn() {}, error() {} },
    });
    await solo.start();
    const soloEndpoint = solo.status().endpoint;
    assert.equal(solo.status().ownedDaemon, true);
    await solo.dispose();
    assert.equal(existsSync(descPath), false, 'single owner dispose must clean descriptor');
    if (process.platform !== 'win32') {
      assert.equal(existsSync(soloEndpoint), false, 'single owner dispose must clean unix socket');
    }
  } finally {
    await client1.dispose().catch(() => {});
    await client2.dispose().catch(() => {});
    try {
      execFileSync(binaryPath, ['core', 'stop'], {
        env: { ...process.env, PEER_AGENT_HOME: home.dir },
        stdio: 'ignore',
      });
    } catch {
      // Ignore cleanup errors if already stopped.
    }
    home.cleanup();
  }
});

for (const transport of ['stdio','daemon']) {
  test('v9 startup refuses migration without restart or transport fallback on '+transport, async t => {
    const home = makeTempDataHome();
    t.after(home.cleanup);
    const db = path.join(home.dir,'project-runtime','matters.sqlite');
    mkdirSync(path.dirname(db),{recursive:true});
    const header = Buffer.alloc(100);
    header.write('SQLite format 3\0');
    header.writeUInt32BE(9,60);
    writeFileSync(db,header);
    let launches = 0;
    const client = createPeerCoreClient({binaryPath:resolveTestBinary(),transport,dataHome:home.dir,
      fallbackToStdio:true,logger:{},spawnImpl:(...args)=>{launches++;return spawn(...args);}});
    try {
      for (let n=0;n<2;n++) await assert.rejects(client.start(),{data:{code:'offline_cutover_required',userVersion:9}});
      assert.equal(launches,1);
      assert.deepEqual(readFileSync(db),header);
    } finally { await client.dispose(); }
  });
}

for (const [name, options] of [
  ['older daemon', {}],
  ['unverified socket owner', { descriptorVersion: releaseVersion, badOwner: true }],
  ['silent daemon', { descriptorVersion: releaseVersion, hangInitialize: true }],
  ['missing attestation', { descriptorVersion: releaseVersion }],
  ['wrong loaded image', { descriptorVersion: releaseVersion, attest: true, mismatch: true }],
]) {
  test('signed bundle blocks ' + name + ' without retiring or falling back', async t => {
    const home = makeTempDataHome();
    const { child } = await startLegacyFixture(t, home, options);
    let spawns = 0;
    const client = upgradeClient(home.dir, {
      fallbackToStdio: true, daemonReadyTimeoutMs: 500,
      spawnImpl() { spawns++; throw Error('unexpected spawn'); },
      signedBundle: {
        ownsEndpoint: () => !options.badOwner,
        resolve: () => ({ native: resolveTestBinary(), identity: { nativeCdhash: 'candidate' } }),
        loaded(pid) { assert.equal(pid, child.pid); if (options.mismatch) throw Error('wrong image'); },
      },
    });
    await assert.rejects(client.start(), { code: 'peer_core_bundle_binding_invalid', causeCode: 'BINDING_INVALID' });
    await client.dispose();
    assert.equal(spawns, 0);
    assert.equal(child.exitCode, null);
    assert.equal(child.signalCode, null);
    assert.equal(existsSync(path.join(home.dir, 'shutdown-request')), false);
    assert.equal(existsSync(path.join(home.dir, 'stopped')), false);
  });
}

test('signed bundle refresh requires a matching authenticated relocation receipt', async t => {
  const home = makeTempDataHome();
  const { child } = await startLegacyFixture(t, home, {
    descriptorVersion: releaseVersion, attest: true, cancelReverse: true, shutdownRpc: true,
  });
  const initial = path.join(home.dir, 'old', 'Peer Agent.app');
  const moved = path.join(home.dir, 'moved', 'Renamed.app');
  mkdirSync(initial, { recursive: true });
  mkdirSync(path.dirname(moved));
  let identity = { executable: initial, nativeCdhash: 'candidate' };
  const client = upgradeClient(home.dir, {
    signedBundle: { ownsEndpoint: () => true, resolve: () => ({ native: resolveTestBinary(), identity }), loaded: pid => assert.equal(pid, child.pid) },
  });
  try {
    await client.start();
    renameSync(initial, moved);
    rmSync(path.dirname(initial), { recursive: true });
    identity = { ...identity, executable: moved };
    assert.equal((await client.request('core.ping')).ok, true);
    identity = { ...identity, executable: '/forged' };
    await assert.rejects(client.request('core.ping'), { causeCode: 'BINDING_INVALID' });
  } finally { await client.dispose(); }
  assert.equal(existsSync(path.join(home.dir, 'shutdown-request')), false);
});

test('signed sibling validation rejects bad signatures, replacement, no execute bit and symlinks',
  { skip: process.platform === 'win32' }, t => {
    const home = makeTempDataHome();
    t.after(home.cleanup);
    const root = path.join(realpathSync.native(home.dir), 'Test.app', 'Contents');
    const host = path.join(root, 'MacOS', 'Peer Agent');
    const native = path.join(root, 'Resources', 'bin', 'peer-native');
    const helper = path.join(path.dirname(native), 'peer-credential-helper');
    for (const file of [host, native, helper]) {
      mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
      writeFileSync(file, 'peer-helper-version:1.2.3!', { mode: 0o700 });
    }
    let badSignature = false;
    const execute = (tool, args) => {
      if (tool.endsWith('/lipo')) return process.arch === 'arm64' ? 'arm64' : 'x86_64';
      if (tool.endsWith('/PlistBuddy')) return '1.2.3';
      assert.equal(tool, '/usr/bin/codesign');
      if (args.includes('-dv')) return 'CDHash=' + 'a'.repeat(40);
      if (args.at(-1) === helper) {
        assert.match(args.at(-2), /82672N97RP.*identifier "peer-credential-helper".*cdhash/);
        if (badSignature) throw signed.blocked();
      }
      return '';
    };
    const verify = () => signed.verify(host, '1.2.3', execute);
    assert.equal(verify().helper, helper);
    const blocked = { causeCode: 'BINDING_INVALID' };
    badSignature = true;
    assert.throws(verify, blocked);
    badSignature = false;
    writeFileSync(helper, 'peer-helper-version:1.2.2!');
    assert.throws(verify, blocked);
    chmodSync(helper, 0o600);
    assert.throws(() => signed.regular(helper), blocked);
    rmSync(helper);
    symlinkSync(native, helper);
    assert.throws(verify, blocked);
  });

test('signed helper worker writes only to the verified live image', { skip: process.platform !== 'darwin' }, async () => {
  const { Worker } = await import('node:worker_threads');
  // Use the running Node slice. System tools can carry multiple arm64e slices.
  const helper = process.execPath;
  const info = spawnSync('/usr/bin/codesign', ['-dv', '--verbose=4', String(process.pid)], { encoding: 'utf8' });
  const actual = info.stderr.match(/^CDHash=([0-9a-f]{40})$/m)?.[1];
  assert.ok(actual);
  for (const hash of [actual, '0'.repeat(40)]) {
    const input = Buffer.from('process.stdout.write("synthetic-only")');
    const shared = new SharedArrayBuffer(1024);
    const worker = new Worker(workerSource, { eval: true,
      workerData: { helper, hash, input, deadline: Date.now() + 5000, shared },
    });
    await once(worker, 'exit');
    const [status, size] = new Int32Array(shared, 0, 2);
    assert.equal(status, hash === actual ? 1 : -1);
    assert.equal(Buffer.from(shared, 8, size).toString(), hash === actual ? 'synthetic-only' : '');
  }
});
