import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { createLlmConfigStore } from '../llm-config-store.mjs';

// A real worker and subprocess protocol; no OS keychain or real credentials.
test('credential lookup is off the main thread, abortable and never grants a tool', async t => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'peer-prediction-credentials-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const helper = fileURLToPath(new URL('./fixtures/credential-lookup.test.sh', import.meta.url));
  const started = path.join(root, 'lookup-started');
  const release = path.join(root, 'lookup-release');
  const request = path.join(root, 'lookup-request.json');
  writeFileSync(path.join(root, '.prediction-credential-fixture'), '');
  const original = process.env.PEER_CREDENTIAL_HELPER_PATH;
  process.env.PEER_CREDENTIAL_HELPER_PATH = helper;
  t.after(() => { if (original === undefined) delete process.env.PEER_CREDENTIAL_HELPER_PATH; else process.env.PEER_CREDENTIAL_HELPER_PATH = original; });
  const configFile = path.join(root, 'llm-providers.json');
  const lock = configFile + '.lock';
  const models = createLlmConfigStore({ configFile, credentialDataHome: root,
    credentialClient: { setSecret() {}, getSecret() { return 'fixture'; } } });
  models.addProvider({ provider: 'openai-compatible', name: 'worker', model: 'worker', apiKey: 'fixture', baseUrl: 'http://localhost/v1' });
  const provider = models.listProviders()[0], controller = new AbortController();
  const lookup = models.resolveCredentialAsync(provider, controller.signal);
  // Only the main thread can release the helper after it receives the request.
  const waitForHelper = async (attempt = 'initial') => {
    const deadline = performance.now() + 4000;
    while (!existsSync(started) && performance.now() < deadline) await delay(10);
    assert.ok(existsSync(started), `lookup ${attempt} reached the credential helper while the main thread remained responsive`);
  };
  await Promise.race([
    waitForHelper(),
    lookup.then(() => assert.fail('lookup resolved before the main thread released the helper')),
  ]);
  assert.equal(JSON.parse(readFileSync(request, 'utf8')).action, 'get');
  writeFileSync(release, '');
  const credential = await lookup;
  assert.equal(credential.apiKey, 'worker-test-secret');
  const rustFixture = process.env.PEER_MODEL_CONFIG_FIXTURE;
  for (let index = 0; index < 54; index += 1) {
    rmSync(started);
    rmSync(release);
    const controller = new AbortController();
    const pending = models.resolveCredentialAsync(provider, controller.signal);
    try {
      await Promise.race([waitForHelper(index), pending.then(() => assert.fail(`lookup ${index} resolved too early`))]);
      assert.equal(JSON.parse(readFileSync(path.join(lock, 'owner.json'), 'utf8')).pid, process.pid);
      // Explicit cancel, session replacement and request deadlines all use the
      // caller signal. Fire each while the actual helper is holding the lock.
      if (index % 3 === 2) setTimeout(() => controller.abort(new DOMException('Prediction deadline', 'TimeoutError')), 0);
      else controller.abort(index % 3 === 1 ? 'session_changed' : 'draft_cancelled');
      await assert.rejects(pending, /CANCELLED/);
    } finally {
      writeFileSync(release, '');
    }
    const deadline = performance.now() + 2000;
    while (existsSync(lock) && performance.now() < deadline) await delay(1);
    assert.equal(existsSync(lock), false, `lookup ${index} released the lock under the live Electron PID`);
    const [providers, rust] = await Promise.all([
      Promise.resolve().then(() => models.listProviders()),
      rustFixture && promisify(execFile)(rustFixture, [root, 'acquire']),
    ]);
    assert.equal(providers[0].id, provider.id);
    if (rust) assert.equal(JSON.parse(rust.stdout).value.models[0].id, provider.id);
    assert.equal(existsSync(lock), false);
  }
});
