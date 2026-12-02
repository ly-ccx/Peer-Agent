import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdtempSync, rmSync, statSync } from 'node:fs';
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
    const statusAfter1 = await client2.request('core.daemon.status', {});
    assert.equal(statusAfter1.connectedClients, 1);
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
