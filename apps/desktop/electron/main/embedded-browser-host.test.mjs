import assert from 'node:assert/strict';
import { mkdtemp, mkdir, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { createEmbeddedBrowserHost } from './embedded-browser-host.mjs';

async function fixture(extra = {}) {
  const calls = [],
    updates = [];
  const sender = new EventEmitter();
  sender.isDestroyed = () => false;
  const wc = Object.assign(new EventEmitter(), {
    id: 42,
    isDestroyed: () => false,
    isDevToolsOpened: () => false,
    getURL: () => 'https://example.test/',
  });
  let attached = false;
  wc.debugger = Object.assign(new EventEmitter(), {
    attach(version) {
      assert.equal(version, '1.3');
      attached = true;
    },
    detach() {
      attached = false;
    },
    isAttached: () => attached,
    async sendCommand(method, params, session) {
      calls.push({ method, params, session });
      return extra.send?.(method, params, session) ?? {};
    },
  });
  const owner = { connection: 'link-1', bot: 'bot-1', conversation: 'chat-1', targetKey: 'page' };
  const source = { visible: true, bot: owner.bot, conversation: owner.conversation, tab: 'tab-1', wc, sender };
  const host = createEmbeddedBrowserHost({
    ensureGuest: async () => source,
    isForeground: () => true,
    isOwned: (s) => s === source,
    publish: (_s, phase) => updates.push(phase),
    ...extra,
  });
  const ctx = { connection: owner.connection, signal: new AbortController().signal };
  const { lease } = await host.handlers['host.browser.attach'](
    { ...owner, stagingProfile: 'managed-1234567890abcdef' },
    ctx,
  );
  let id = 0;
  function rpc(method, payload, sessionId = null, address = {}) {
    return host.handlers['host.browser.' + method](
      { address: { lease, requestId: String(++id), sessionId, ...address }, payload },
      ctx,
    );
  }
  const command = (method, params) =>
    rpc('command', { method, params, targetId: lease.generation }, lease.generation);
  return { lease, owner, host, rpc, command, calls, updates, wc, sender };
}
test('takeover waits for physical dispatch, then requires an accepted fresh observation after handback', async () => {
  let release;
  const f = await fixture({
    send: (method) =>
      method === 'Input.insertText'
        ? new Promise((r) => {
            release = r;
          })
        : {},
  });
  const seed = await f.rpc('events', { subscription: 1, cursor: 0 });
  const writing = f.command('Input.insertText', { text: 'fixture' });
  const pausing = f.host.control(f.sender, { tab: f.lease.tab, action: 'takeover' });
  assert.equal(f.updates.at(-1), 'PauseAndDrain');
  assert.equal((await f.command('Input.insertText', { text: 'late' })).error, 'PAUSED');
  f.wc.debugger.emit('message', {}, 'Fetch.requestPaused', {
    requestId: 'draining', request: { url: 'https://example.test/poll', method: 'GET' },
  });
  const batch = await f.rpc('events', { subscription: 1, cursor: seed.result.events.at(-1).seq });
  const { requestId } = batch.result.events.at(-1).params;
  assert.equal((await f.command('Fetch.continueRequest', { requestId })).error, 'PAUSED');
  assert.equal(f.calls.some((call) => call.method === 'Fetch.continueRequest'), false);
  release({});
  await writing;
  assert.equal((await pausing).phase, 'UserTakeover');
  assert.equal((await f.command('Input.insertText', { text: 'later' })).error, 'PAUSED');
  await f.host.control(f.sender, { tab: f.lease.tab, action: 'handback' });
  assert.equal((await f.command('Input.insertText', { text: 'old observation' })).error, 'PAUSED');
  const fresh = await f.rpc('observeBegin', null);
  assert.equal(
    (await f.rpc('observeEnd', { token: 'stale', toolCallId: 'call', documentEpoch: 1 })).error,
    'STALE',
  );
  await f.rpc('observeEnd', { token: fresh.result.token, toolCallId: 'call', documentEpoch: 1 });
  assert.equal(f.updates.at(-1), 'AgentRunning');
  assert.equal(f.calls.filter((c) => c.method === 'Input.insertText').length, 1);
});
for (const [method, url, extra] of [
  ['Fetch.continueRequest', 'https://example.test/poll', {}],
  ['Fetch.failRequest', 'https://unapproved.test/resource', { errorReason: 'BlockedByClient' }],
  ['Fetch.continueWithAuth', 'https://example.test/login', { authChallengeResponse: { response: 'CancelAuth' } }],
]) {
  test(`handback admits supervisor ${method} while fresh observation still gates input`, async () => {
    const f = await fixture();
    const control = (action) => f.host.control(f.sender, { tab: f.lease.tab, action });
    const events = (cursor) => f.rpc('events', { subscription: 1, cursor }).then((r) => r.result.events);
    let cursor = (await events(0)).at(-1).seq;
    async function intercept(physicalId) {
      const auth = method === 'Fetch.continueWithAuth';
      const name = auth ? 'Fetch.authRequired' : 'Fetch.requestPaused';
      f.wc.debugger.emit('message', {}, name, auth
        ? { requestId: physicalId, authChallenge: { source: 'Server' } }
        : { requestId: physicalId, request: { url, method: 'GET' } });
      const rows = await events(cursor);
      cursor = rows.at(-1).seq;
      assert.equal(rows.at(-1).method, name);
      return { requestId: rows.at(-1).params.requestId, ...extra };
    }

    const retired = await intercept('before-takeover');
    await control('takeover');
    assert.equal((await f.command(method, retired)).error, 'PAUSED');
    assert.equal((await control('handback')).phase, 'ForceReobserve');
    const before = await intercept('before-observe');
    const first = await f.command(method, before);
    assert.equal(first.error, undefined);
    assert.deepEqual(first.result, {});
    // A late reply from the interception disabled by takeover must never hit CDP.
    assert.equal((await f.command(method, retired)).error, 'PAUSED');
    assert.equal((await f.command('Page.navigate', { url })).error, 'PAUSED');
    assert.equal((await f.rpc('command', { method, params: before }, 'detached-session')).error, 'STALE');

    const { result: { token } } = await f.rpc('observeBegin', null);
    const during = await intercept('during-observe');
    assert.deepEqual((await f.command(method, during)).result, {});
    assert.equal((await f.command('Input.insertText', { text: 'stale' })).error, 'PAUSED');
    assert.equal((await f.command('Runtime.evaluate', { expression: '1+1' })).error, 'UNSUPPORTED');
    assert.deepEqual(f.calls.filter((c) => c.method === method).map((c) => c.params),
      [{ requestId: 'before-observe', ...extra }, { requestId: 'during-observe', ...extra }]);
    assert.equal(f.calls.some((c) => ['Input.insertText', 'Page.navigate', 'Runtime.evaluate'].includes(c.method)), false);
    assert.equal((await f.rpc('observeEnd', { token, toolCallId: 'fresh', documentEpoch: 2 })).result.observed, true);
    assert.deepEqual((await f.command('Input.insertText', { text: 'fresh' })).result, {});
  });
}

test('guest scopes, bounded continuity, explicit teardown and the private method allowlist', async () => {
  const f = await fixture();
  assert.equal(
    (await f.rpc('observeBegin', null, null, { lease: { ...f.lease, bot: 'another' } })).error,
    'CLOSED',
  );
  assert.equal((await f.command('Runtime.evaluate', { expression: '1+1' })).error, 'UNSUPPORTED');
  assert.equal((await f.host.control({}, { tab: f.lease.tab, action: 'takeover' })).ok, false);
  const first = await f.rpc('events', { subscription: 1, cursor: 0 });
  for (let i = 0; i < 140; i++) f.wc.debugger.emit('message', {}, 'Page.loadEventFired', {});
  assert.equal((await f.rpc('events', { subscription: 1, cursor: first.result.events[0].seq })).result.lost, true);
  assert.equal((await f.rpc('events', { subscription: 2, cursor: 0 })).result.events.length, 1);
  f.host.disconnect('wrong-connection');
  assert.equal(f.wc.debugger.isAttached(), true);
  f.host.disconnect(f.owner.connection);
  assert.equal(f.wc.debugger.isAttached(), false);
  assert.equal((await f.command('Page.enable', {})).error, 'CLOSED');
});
test('Goal screenshot is accepted only for a current verified D2 observation and is invalidated on navigation', async () => {
  let live = true;
  const recorded = [],
    invalidated = [];
  const f = await fixture({
    checkObservation: async () => live,
    recordGoal: (arg) => {
      recorded.push(arg);
      return 'local-web-ui-artifact://fixture';
    },
    invalidateGoal: (...args) => invalidated.push(args),
  });
  async function finish(sensitivity) {
    const {
      result: { token },
    } = await f.rpc('observeBegin', null);
    return f.rpc('observeEnd', {
      token,
      documentEpoch: 2,
      toolCallId: 'call',
      goal: { planId: 'plan', sensitivity },
    });
  }
  assert.equal((await finish('D3')).error, 'UNSUPPORTED');
  live = false;
  assert.equal((await finish('D2')).error, 'STALE');
  live = true;
  assert.equal((await finish('D2')).result.artifactRef, 'local-web-ui-artifact://fixture');
  assert.equal(recorded.length, 1);
  f.wc.emit('did-start-navigation');
  assert.deepEqual(invalidated, [[f.owner.conversation, f.lease.generation, 'navigate']]);
});

test('server authentication challenges stop agent input and admit a settled human takeover', async () => {
  const f = await fixture();
  f.wc.debugger.emit('message', {}, 'Fetch.authRequired', {
    requestId: 'req',
    authChallenge: { source: 'Server' },
  });
  assert.equal(f.updates.at(-1), 'waiting_user');
  assert.equal((await f.command('Input.insertText', { text: 'late' })).error, 'PAUSED');
  assert.equal((await f.host.control(f.sender, { tab: f.lease.tab, action: 'takeover' })).phase, 'UserTakeover');
});

test('an upload accepts the registered data-home alias and rejects symlinks inside a staged upload', async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'peer-upload-alias-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const real = path.join(root, 'real');
  await mkdir(real);
  const dataHome = path.join(root, 'alias');
  await symlink(real, dataHome, process.platform === 'win32' ? 'junction' : 'dir');
  const stage = path.join(
    dataHome,
    'project-runtime',
    'browser-profiles',
    'managed-1234567890abcdef',
    'upload-fixture',
  );
  await mkdir(stage, { recursive: true });
  const file = path.join(stage, 'fixture.txt');
  await writeFile(file, 'Synthetic input');
  const f = await fixture({ dataHome });
  const set = (files) => f.command('DOM.setFileInputFiles', { objectId: 'obj', files });
  assert.ok((await set([file])).result);
  const outside = path.join(root, 'other.txt');
  await writeFile(outside, 'Out of scope');
  assert.equal((await set([outside])).error, 'UNSUPPORTED');
  if (process.platform !== 'win32') {
    const link = path.join(stage, 'link');
    await symlink(file, link);
    assert.equal((await set([link])).error, 'UNSUPPORTED');
  }
  assert.equal(f.calls.filter((call) => call.method === 'DOM.setFileInputFiles').length, 1);
});
