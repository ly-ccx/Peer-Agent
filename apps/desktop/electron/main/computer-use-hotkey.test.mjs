import assert from 'node:assert/strict';
import test from 'node:test';
import { COMPUTER_USE_STOP_ACCELERATOR, createComputerUseHotkey, updateComputerUsePolicy } from './computer-use-hotkey.mjs';

test('registers the system emergency chord, dispatches Stop, and releases only its chord', async () => {
  const registrations = new Map();
  let called = 0;
  const shortcuts = {
    register(key, action) { registrations.set(key, action); return true; },
    unregister(key) { registrations.delete(key); },
    isRegistered: key => registrations.has(key),
  };
  const hotkey = createComputerUseHotkey({ shortcuts, stop: () => { called++; } });
  assert.equal(hotkey.status(), false);
  const owner = hotkey.start();
  assert.equal(hotkey.status(), true);
  registrations.get(COMPUTER_USE_STOP_ACCELERATOR)();
  await Promise.resolve();
  assert.equal(called, 1);
  owner.dispose();
  assert.equal(hotkey.status(), false);
  assert.equal(registrations.size, 0);

  const conflict = createComputerUseHotkey({ shortcuts: { ...shortcuts, register: () => false }, stop: assert.fail });
  conflict.start().dispose();
  assert.equal(conflict.status(), false);
});

test('requires the helper and the registered shortcut before enabling, while preserving Core CAS', async () => {
  const methods = [];
  let helperReady = false, hotkeyReady = false, revision = 0;
  const client = { request(method, params) {
    methods.push([method, params]);
    return method === 'computerUse.policy.get'
      ? { ok: true, revision, helper: { ready: helperReady } }
      : { ok: true };
  } };
  const update = (enabled, expectedRevision = 0) => updateComputerUsePolicy({
    client, hotkeyReady: () => hotkeyReady, expectedRevision, policy: { enabled, allowed_apps: [], bot_apps: {} },
  });
  assert.equal((await update(true)).code, 'COMPUTER_USE_NOT_READY');
  helperReady = true;
  assert.equal((await update(true)).code, 'COMPUTER_USE_NOT_READY');
  assert.ok(methods.every(([method]) => method === 'computerUse.policy.get'));
  hotkeyReady = true;
  revision = 1;
  assert.deepEqual(await update(true), { ok: false, code: 'COMPUTER_USE_POLICY_CONFLICT', revision: 1 });
  assert.deepEqual(await update(true, 1), { ok: true });
  assert.deepEqual(methods.at(-1), ['computerUse.policy.update', {
    version: 1, expectedRevision: 1, policy: { enabled: true, allowed_apps: [], bot_apps: {} },
  }]);
  helperReady = hotkeyReady = false;
  assert.deepEqual(await update(false, 1), { ok: true });
  assert.equal(methods.at(-1)[1].policy.enabled, false);
});
