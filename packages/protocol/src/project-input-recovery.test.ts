import assert from 'node:assert/strict';
import test from 'node:test';
import { normalizeProjectInputRuntimeOverride } from './project-input-recovery.ts';

test('runtime model ids keep factory parameter lists and reject shell metacharacters', () => {
  const cursor = 'grok-4.7[context=256k,reasoning_effort=high,fast=true]';
  for (const model of [cursor, 'default[]', 'composer-2.5[fast=true]', 'vendor/model:tag', 'user@host+build', 'gemini-4-neon', 'a'.repeat(256)]) {
    assert.deepEqual(normalizeProjectInputRuntimeOverride({ kind: 'peer', model }), { kind: 'peer', model });
  }
  for (const model of ['', ' bad', 'a;b', 'a$b', 'a`b', 'a\nb', 'a"b', "a'b", 'a|b', 'a&b', 'a<b', 'a>b', 'a\\b', 'a b', '\0hidden', 'a'.repeat(257), 'vendor//model', 'a/../b']) {
    assert.throws(() => normalizeProjectInputRuntimeOverride({ kind: 'peer', model }));
  }
  assert.throws(() => normalizeProjectInputRuntimeOverride({ kind: 'peer', effort: 'high[fast=true]' }));
  assert.throws(() => normalizeProjectInputRuntimeOverride({ kind: 'peer', profileOverride: 'a/b' }));
  assert.throws(() => normalizeProjectInputRuntimeOverride({ kind: 'peer', profileOverride: 'a:b' }));
  assert.deepEqual(
    normalizeProjectInputRuntimeOverride({ kind: 'peer', effort: 'xhigh', profileOverride: 'work' }),
    { kind: 'peer', effort: 'xhigh', profileOverride: 'work' },
  );
});
