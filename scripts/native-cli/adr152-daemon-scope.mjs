// Source-candidate daemon audit, with one identical authorized read at each
// model-wire boundary and isolated data. The only model endpoint is loopback.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { spawn, spawnSync } from 'node:child_process';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '../../packages/credential-helper/dist/index.js';
import { createLlmConfigStore } from '../../apps/desktop/electron/main/llm-config-store.mjs';

const [, , executable = 'target/debug/peer-native', helper = 'target/debug/examples/vault-fixture'] = process.argv;
const measuredTool = 'read_file';
const at = '2026-12-05T12:00:00.000Z';
const source = 'ADR 152 same owned source';
const otherMessage = 'Separate conversation history. '.repeat(4800);
const samples = 8;

function processUsage(pid) {
  const sample = spawnSync('ps', ['-p', String(pid), '-o', 'time=', '-o', 'rss='], { encoding: 'utf8' });
  assert.equal(sample.status, 0, sample.stderr);
  const [time, rss] = sample.stdout.trim().split(/\s+/);
  return { cpuSeconds: time.split(':').reduce((seconds, segment) => seconds * 60 + Number(segment), 0),
    rssKiB: Number(rss) };
}

async function audit(otherConversations) {
  // Keep socket paths short enough for Unix domain sockets on macOS.
  const home = mkdtempSync(path.join(tmpdir(), 'peer-g01-'));
  const workspace = path.join(home, 'workspace');
  mkdirSync(workspace);
  writeFileSync(path.join(workspace, 'proof.txt'), source);
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });

  const elapsed = [];
  let dispatchStart;
  let modelError;
  const model = createServer(async (request, response) => {
    try {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const requestBody = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      if (dispatchStart === undefined) {
        assert.ok(requestBody.tools.some(tool => tool.function.name === measuredTool));
        dispatchStart = performance.now();
        response.end('data: ' + JSON.stringify({ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: 'wire-' + randomUUID(),
          type: 'function', function: { name: measuredTool, arguments: '{"path":"proof.txt"}' } }] }, finish_reason: 'tool_calls' }] }) + '\n\ndata: [DONE]\n\n');
      } else {
        elapsed.push(performance.now() - dispatchStart);
        dispatchStart = undefined;
        assert.ok(requestBody.messages.some(message => message.role === 'tool' && JSON.stringify(message.content).includes(source)));
        response.end('data: ' + JSON.stringify({ choices: [{ index: 0, delta: { content: 'Read verified.' },
          finish_reason: 'stop' }] }) + '\n\ndata: [DONE]\n\n');
      }
    } catch (error) {
      modelError = error;
      response.destroy();
    }
  });
  model.listen(0, '127.0.0.1');
  await once(model, 'listening');
  const config = createLlmConfigStore({ configFile: path.join(home, 'llm-providers.json'),
    credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: path.resolve(helper), dataHome: home })),
    providerFetch: () => { throw new Error('No provider discovery in this fixture'); } });
  config.addProvider({ provider: 'openai', groupId: 'daemon-audit', model: 'fixture', name: 'Fixture only',
    apiKey: 'isolated-fixture-key', baseUrl: 'http://127.0.0.1:' + model.address().port,
    wireOverride: 'openai-chat', metadataSource: 'custom' });
  const [provider] = config.listProviders();

  const daemon = spawn(path.resolve(executable), ['core', '--daemon'], {
    env: { ...process.env, PEER_AGENT_HOME: home, PEER_CREDENTIAL_HELPER_PATH: path.resolve(helper) },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let socket;
  let stderr = '';
  daemon.stderr.on('data', chunk => { stderr += chunk; });
  const stopped = once(daemon, 'close');
  try {
    await Promise.race([once(daemon.stdout, 'data'),
      stopped.then(([code]) => { throw new Error('Daemon exited before ready: ' + code + ' ' + stderr); })]);
    const descriptor = JSON.parse(readFileSync(path.join(home, 'core-daemon.json'), 'utf8'));
    socket = createConnection(descriptor.endpoint);
    await once(socket, 'connect');
    const replies = new Map();
    let id = 0;
    function call(method, params) {
      return new Promise((resolve, reject) => {
        const requestId = ++id;
        const timer = setTimeout(() => { replies.delete(requestId); reject(new Error('RPC timeout ' + method)); }, 10000);
        replies.set(requestId, row => {
          clearTimeout(timer);
          if (row.error) reject(new Error(method + ': ' + JSON.stringify(row.error)));
          else resolve(row.result);
        });
        socket.write(JSON.stringify({ id: requestId, jsonrpc: '2.0', method, params }) + '\n');
      });
    }
    const notifications = new Map();
    createInterface({ input: socket, crlfDelay: Infinity }).on('line', line => {
      const frame = JSON.parse(line);
      if (replies.has(frame.id)) {
        const read = replies.get(frame.id);
        replies.delete(frame.id);
        read(frame);
      } else if (frame.method === 'chat:stream:permission-request') {
        call('classic.permission.decide', { toolCallId: frame.params.call.toolCallId, decision: 'approve' })
          .catch(error => notifications.get(frame.params.streamId)?.reject(error));
      } else if (['chat:stream:done', 'chat:stream:error'].includes(frame.method)) {
        const waiting = notifications.get(frame.params.streamId);
        if (frame.method === 'chat:stream:done') waiting?.resolve();
        else waiting?.reject(new Error(JSON.stringify(frame.params)));
      }
    });
    await call('core.initialize', { protocolVersion: 1, authToken: descriptor.authToken,
      client: { name: 'adr152-daemon-audit', version: '1' } });
    const createConversation = title => call('classic.conversations.create', { title, workspacePath: workspace, mode: 'chat' });
    let otherHistoryBytes = 0;
    for (let index = 0; index < otherConversations; index++) {
      const other = await createConversation('Separate ' + index);
      await call('classic.conversations.appendMessage', {
        id: other.id, message: { id: 'old-record', role: 'user', content: otherMessage, createdAt: at },
      });
      otherHistoryBytes += statSync(path.join(home, 'conversations', other.id + '.jsonl')).size;
    }
    const conversations = [];
    for (let index = 0; index < samples; index++) {
      const owned = await createConversation('Owned tool read');
      await call('classic.conversations.appendMessage', {
        id: owned.id, message: { id: 'prompt', role: 'user', content: 'Read proof.txt.', createdAt: at },
      });
      conversations.push(owned.id);
    }
    const begin = processUsage(daemon.pid);
    const wall = performance.now();
    let sourceBytes = 0;
    for (const conversationId of conversations) {
      const streamId = randomUUID();
      let timer;
      const done = new Promise((resolve, reject) => {
        notifications.set(streamId, { resolve, reject });
        timer = setTimeout(() => reject(new Error('stream settlement timed out')), 20000);
      });
      try {
        await Promise.all([done, call('classic.chat.send', {
          conversationId, streamId, assistantMessageId: randomUUID(), workspacePath: workspace,
          modelProviderId: provider.id, allowlist: ['local.file.read'],
        })]);
      } finally {
        clearTimeout(timer);
        notifications.delete(streamId);
      }
      assert.ifError(modelError);
      const body = readFileSync(path.join(home, 'conversations', conversationId + '.jsonl'), 'utf8');
      sourceBytes += Buffer.byteLength(body);
      const rows = body.trim().split('\n').map(line => JSON.parse(line));
      const observation = rows.flatMap(row => row.segments ?? []).find(segment => segment.type === 'tool-call');
      assert.equal(observation.result.status, 'success');
      assert.ok(observation.result.evidence.evidenceId.length);
    }
    const wallMs = performance.now() - wall;
    const end = processUsage(daemon.pid);
    assert.equal(elapsed.length, samples);
    const ordered = elapsed.toSorted((a, b) => a - b);
    console.log(JSON.stringify({ otherConversations, otherHistoryBytes, toolSamples: samples, settledHistoryBytes: sourceBytes,
      wireObservedToolSettlementMs: elapsed, medianMs: (ordered[3] + ordered[4]) / 2, wallMs,
      daemonCpuSeconds: end.cpuSeconds - begin.cpuSeconds,
      daemonCpuPercent: (end.cpuSeconds - begin.cpuSeconds) * 100000 / wallMs,
      daemonBeforeRssKiB: begin.rssKiB, daemonAfterRssKiB: end.rssKiB, fixture: home }));
  } finally {
    socket?.end();
    if (daemon.exitCode === null) daemon.kill('SIGTERM');
    await stopped;
    model.closeAllConnections();
    await new Promise(resolve => model.close(resolve));
  }
}

await audit(0);
await audit(48);
