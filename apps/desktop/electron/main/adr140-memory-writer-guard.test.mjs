import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import test from 'node:test';

import { createPeerCoreClient, isPeerCoreClassicEnabled, readMemoryWriterGuard } from './peer-core-client.mjs';

function fixture(t, phase = 'published', writerFloor = 16) {
  const temp = mkdtempSync(path.join(os.tmpdir(), 'adr140-desktop-'));
  const home = path.join(temp, 'home');
  const workspaceId = randomUUID();
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  function write(root, file, contents) {
    const target = path.join(root, file);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, typeof contents === 'string' ? contents : JSON.stringify(contents));
  }
  write(home, 'project-runtime/memory-format.json', {
    writerFloor, phase, schemaVersion: 1, migrationId: randomUUID(), updatedAt: new Date().toISOString(),
  });
  write(home, 'projects/registry.json', {
    schemaVersion: 1, projects: [{ workspaceId, path: temp, realPath: temp, createdAt: new Date().toISOString(), previousPaths: [] }],
  });
  return { temp, home, workspaceId, write };
}

test('ADR 140 rejects an old binary and forces Native over every legacy selector', async (t) => {
  const { home } = fixture(t);
  assert.equal(readMemoryWriterGuard(home).code, 'legacy_memory_writer_fenced');
  for (const PEER_CORE_ENGINE of ['ts', 'node', 'legacy']) {
    assert.equal(isPeerCoreClassicEnabled({ PEER_CORE_ENGINE, PEER_CORE_CLASSIC: '0' }, home), true);
  }
  let calls = 0;
  const client = createPeerCoreClient({
    dataHome: home,
    binaryPath: 'old-fixture',
    transport: 'daemon',
    fallbackToStdio: true,
    spawnImpl() {
      assert.fail('old binary was not allowed to start against the selected home');
    },
    spawnSyncImpl(binary, args, options) {
      calls += 1;
      assert.equal(binary, 'old-fixture');
      assert.deepEqual(args, ['core', 'memory-writer-floor']);
      assert.notEqual(options.env.PEER_AGENT_HOME, home);
      return { status: 2, stdout: '' };
    },
  });
  await assert.rejects(client.start(), { code: 'memory_writer_floor_unsupported', readOnly: true });
  assert.equal(calls, 1);
  assert.equal(client.status().state, 'exited');
});

test('ADR 140 rejects a live old daemon without starting a new Core', async (t) => {
  const { temp, home, write } = fixture(t);
  const endpoint = process.platform === 'win32'
    ? `\\\\.\\pipe\\adr140-${randomUUID()}`
    : path.join(temp, 'c');
  const authToken = randomUUID();
  write(home, 'core-daemon.json', { version: 1, endpoint, authToken, pid: process.pid });

  const requests = [];
  let connection;
  const server = net.createServer((socket) => {
    connection = socket;
    const lines = createInterface({ input: socket });
    lines.on('line', (line) => {
      const request = JSON.parse(line);
      requests.push(request);
      const reply = {
        jsonrpc: '2.0',
        id: request.id,
        result: { protocolVersion: 1, server: { version: '0.1.0-rc.46' }, pid: process.pid },
      };
      socket.write(`${JSON.stringify(reply)}\n`);
    });
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(endpoint, resolve);
  });
  t.after(async () => {
    connection?.destroy();
    await new Promise((resolve) => server.close(resolve));
  });

  const spawns = [];
  const client = createPeerCoreClient({
    dataHome: home,
    binaryPath: 'v16-fixture',
    transport: 'daemon',
    fallbackToStdio: true,
    spawnSyncImpl: () => ({ status: 0, stdout: '16\n' }),
    spawnImpl(_binary, args) {
      spawns.push(args);
      throw new Error('unexpected Core launch');
    },
    logger: {},
  });
  t.after(() => client.dispose());

  const error = await client.start().catch((failure) => failure);
  assert.deepEqual(spawns, []);
  assert.equal(error.code, 'memory_writer_floor_unsupported');
  assert.equal(error.readOnly, true);
  assert.equal(client.status().state, 'exited');
  assert.equal(requests.length, 1);
  assert.equal(requests[0].method, 'core.initialize');
  assert.equal(requests[0].params.authToken, authToken);
});

test('ADR 140 reports actual legacy drift and partial or future formats', (t) => {
  const published = fixture(t);
  published.write(published.home, `projects/${published.workspaceId}/memory/items.jsonl`, '{"unsafe":"legacy"}\n');
  assert.deepEqual(readMemoryWriterGuard(published.home), {
    code: 'legacy_drift_detected', writerFloor: 16, readOnly: true,
  });
  const incomplete = fixture(t, 'fenced');
  assert.equal(readMemoryWriterGuard(incomplete.home).code, 'memory_migration_incomplete');
  const future = fixture(t, 'published', 17);
  assert.equal(readMemoryWriterGuard(future.home).code, 'memory_writer_floor_unsupported');
});
