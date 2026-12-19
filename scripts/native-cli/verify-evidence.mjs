// ADR 133 retired the runtime-node readers. Check the native producers' actual
// receipts here, while their absolute fixture paths still belong to this shard.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const root = process.argv[2];
const read = path => JSON.parse(readFileSync(path, 'utf8'));
const episodes = readFileSync(join(root, 'roots.jsonl'), 'utf8').trim().split('\n').map(line => JSON.parse(line));
for (const name of [
  'native_model_file_shell_result_evidence_and_pause_use_the_public_composition_root',
  'denial_is_a_real_persisted_result_without_effect',
]) {
  const matching = episodes.filter(row => row.case === name);
  assert.ok(matching.length > 0, `Missing native episode: ${name}`);
  for (const row of matching) {
    const trace = read(join(row.root, 'model-http-trace.json'));
    assert.ok(Array.isArray(trace) && trace.length > 0, `Missing HTTP trace: ${name}`);
  }
}
for (const bypass of [false, true]) {
  const trace = read(join(root, `oauth-https-proxy-${bypass}.json`));
  assert.ok(trace.originRequests.length > 0);
  assert.equal(trace.proxyConnects.length === 0, bypass);
}
