import assert from 'node:assert/strict';
import test from 'node:test';
import {
  isDefiniteProjectInputRejectionCode,
  normalizeProjectInputRuntimeOverride,
} from './project-input-recovery.ts';
import { resolveRuntimeImageInputSupport } from './project.ts';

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

test('attachment rejection codes are definite rejections and image capability uses three-state fallback', () => {
  for (const code of [
    'CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED',
    'CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED',
    'CONVERSATION_ATTACHMENT_TOO_LARGE',
    'CONVERSATION_ATTACHMENT_MISSING',
    'CONVERSATION_ATTACHMENT_UNSUPPORTED',
    'RUNTIME_ATTACHMENT_UNSUPPORTED',
  ]) {
    assert.equal(isDefiniteProjectInputRejectionCode(code), true, code);
  }
  assert.equal(resolveRuntimeImageInputSupport('peer', {}), true);
  assert.equal(resolveRuntimeImageInputSupport('codex', {}), true);
  assert.equal(resolveRuntimeImageInputSupport('claude_code', {}), true);
  assert.equal(resolveRuntimeImageInputSupport('acp', {}), undefined);
  assert.equal(resolveRuntimeImageInputSupport('acp', {}, [{ supportsVision: true }]), true);
  assert.equal(resolveRuntimeImageInputSupport('acp', { supportsImageInput: false }, [{ supportsVision: true }]), false);
  assert.equal(resolveRuntimeImageInputSupport('codex', { supportsImageInput: false }), false);
});

test('all definite input rejection codes including empty, limits, matter, runtime, and browser codes are covered', () => {
  for (const code of [
    'EMPTY_INPUT',
    'INPUT_TOO_LARGE',
    'ATTACHMENT_LIMIT',
    'INVALID_ATTACHMENT',
    'MATTER_RUN_UNAVAILABLE',
    'MATTER_UNAVAILABLE',
    'MATTER_ERASURE_PENDING',
    'MATTER_SCHEMA_UNSUPPORTED',
    'MATTER_CLOSING_BLOCKED',
    'RESOURCE_FEEDBACK_SOURCE_CHANGED',
    'input_runtime_conflict',
    'runtime_scope_mismatch',
    'invalid_runtime_binding',
    'BROWSER_SELECTION_REQUIRED',
    'BROWSER_ATTACH_SCOPE_CHANGED',
    'BROWSER_ATTACH_SELECTION_EXPIRED',
  ]) {
    assert.equal(isDefiniteProjectInputRejectionCode(code), true, code);
  }
  assert.equal(isDefiniteProjectInputRejectionCode('INPUT_QUEUE_UNAVAILABLE'), false);
  assert.equal(isDefiniteProjectInputRejectionCode('INPUT_SUBMISSION_FAILED'), false);
});
