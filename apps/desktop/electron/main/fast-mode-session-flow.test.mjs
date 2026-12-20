import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const readSource = (path) => readFile(new URL(path, import.meta.url), 'utf8');

test('request-scoped Fast mode flows through main, classicCoreBridge, and Rust Core Responses runtime', async () => {
  const [main, bridge, classicRs, wireRs] = await Promise.all([
    readSource('./main.mjs'),
    readSource('./classic-core-bridge.mjs'),
    readSource('../../../../crates/peer-core-rpc/src/classic.rs'),
    readSource('../../../../crates/peer-runtime/src/model/wire/runtime.rs'),
  ]);

  assert.match(main, /startTask:\s*\(payload,\s*sender\)\s*=>\s*classicCoreBridge\.chatStartTask\(payload,\s*sender\)/);
  assert.match(main, /handleChatSend\([\s\S]*fastMode = false[\s\S]*classicCoreBridge\.send\(\{[\s\S]*fastMode/);
  assert.match(bridge, /fastMode:\s*Boolean\(params\.fastMode\)/);
  assert.match(classicRs, /fast_mode/);
  assert.match(wireRs, /service_tier.*priority|priority.*service_tier/s);
});
