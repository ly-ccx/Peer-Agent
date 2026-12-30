import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { checkJsonIdentity, identityFiles } from './check-json-identity.mjs';

const read = file => readFileSync(new URL('../' + file, import.meta.url), 'utf8');
const sources = new Map(identityFiles.map(file => [file, read(file)]));
function mutate(suffix, before, replacement) {
  const file = identityFiles.find(name => name.endsWith(suffix + '.rs'));
  const source = sources.get(file);
  assert.ok(source.includes(before), before);
  const mutated = source.replace(before, replacement);
  return checkJsonIdentity(path => path === file ? mutated : sources.get(path));
}

test('registered Rust branches and non-comparison byte contracts remain valid', () => {
  const files = ['protocol/src/permission_digest', 'store/src/model_config', 'store/src/policy/vault_rules/browser'];
  assert.deepEqual(checkJsonIdentity(read, files.map(name => 'crates/peer-' + name + '.rs')), []);
  assert.deepEqual(mutate('runtime/src/model_auth', 'fn validate_value', [
    '/* fn validate_value() { /* serde_json::to_string(&c) */ } */',
    '#[cfg(test)] fn fixture() { serde_json::to_string(&cfg); }',
    'fn validate_value',
  ].join('\n')), []);
});

test('qualified, aliased, Debug, SQL and digest regressions are blocked inside their Rust owners', () => {
  for (const code of [
    'serde_json::to_string(&current);',
    'use serde_json::{to_vec as encode}; encode(&current);',
    'use serde_json as codec; codec::to_string_pretty(&current);',
    'use peer_protocol::javascript_json_string as js; js(&current);',
    'format!("{current:#?}");',
    'format!("{current}");',
    'dbg!(&current);',
    'format!("{:?}", current);',
    'digest(&bytes).unwrap_or_default();',
  ]) {
    assert.match(mutate('runtime/src/model_auth', 'let current = Self::channel', code + 'let current = Self::channel').join(), /byte comparison/);
  }
  assert.match(mutate('mirror/logical', "AND typeof(body)='blob'", 'AND body\n = ?').join(), /byte comparison/);
  assert.match(mutate('routines/operation', 'self.legacy_fingerprint()?', 'self.payload.to_string(); self.legacy_fingerprint()?').join(), /byte comparison/);
  assert.match(mutate('approval_identity', 'hash(request)?', 'hash(request)?; hash(request)?').join(), /byte comparison/);
});

test('removing a branch or a consumer fails even if a comment repeats the call', () => {
  for (const [file, call] of [
    ['routines/operation', 'self.valid_receipt(r)'],
    ['approval_identity', 'owner.check_request(policy, &pending.fingerprint, request)?'],
    ['approval_identity', 'owner.check_request(policy, &stored, request)?'],
    ['approval_identity', 'self.check(policy)?'],
    ['approval_identity', 'self.parent_conversation_id != policy.conversation_id'],
    ['approval_identity', 'check_fingerprint(stored, request)?'],
    ['approval_identity', 'stored.to_mut()[OWNER_FIELD] = json!(owner)'],
    ['approval_identity', 'receipt(tx, operation, &identity, stored.as_ref())?'],
    ['vault_rules', 'pending.matches_decision(decided)'],
    ['model_config/binding', 'same_model_config(current, original)'],
    ['mirror/logical', 'original != candidate'],
    ['conversation_host/tool', 'worker.observe(observation)'],
    ['conversation_host/readonly_worker', 'self.0.pop_front()'],
  ]) assert.match(mutate(file, call, 'true /* ' + call + ' */').join(), /missing ordered check/);
});

test('extra production call sites require review even behind an import alias', () => {
  const file = 'crates/peer-other/src/new.rs';
  const code = 'use peer_protocol::JsonIdentityDomain as Id; fn extra() { Id::Routine.fingerprint(value); }';
  assert.match(checkJsonIdentity(path => path === file ? code : sources.get(path), [file]).join(), /undeclared identity/);
});
