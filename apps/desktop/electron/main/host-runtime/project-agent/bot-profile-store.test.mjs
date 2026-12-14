import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { cleanDisplayName, createBotProfileStore } from './bot-profile-store.mjs';

test('cleanDisplayName preserves filesystem characters, reserved names, and trailing dots while stripping control/bidi chars', () => {
  assert.equal(cleanDisplayName('  笔记. '), '笔记.');
  assert.equal(cleanDisplayName('a/b'), 'a/b');
  assert.equal(cleanDisplayName('a\\b.'), 'a\\b.');
  assert.equal(cleanDisplayName('UI/UX: 客服? <v2>*'), 'UI/UX: 客服? <v2>*');
  assert.equal(cleanDisplayName('con'), 'con');
  assert.equal(cleanDisplayName('COM1'), 'COM1');
  assert.equal(cleanDisplayName('lpt9'), 'lpt9');
  assert.equal(cleanDisplayName('..'), '..');
  assert.equal(cleanDisplayName('  /foo\\bar\x07... '), '/foo\\bar...');
  assert.equal(cleanDisplayName(`\u0001${'甲'.repeat(41)}`), '甲'.repeat(40));
  assert.equal(cleanDisplayName(''), '');
  assert.equal(cleanDisplayName('   '), '');
  assert.equal(cleanDisplayName('\u0000\u001f\u007f'), '');
  assert.equal(cleanDisplayName(' \u200b\u200f\u202a\u202e '), '');
});

test('botProfileStore.create persists special display names and rejects control-only names', () => {
  const rootDir = mkdtempSync(path.join(tmpdir(), 'peer-bot-profile-store-'));
  try {
    const store = createBotProfileStore({ rootDir });
    const created = store.create({
      workspaceId: '11111111-1111-4111-8111-111111111111',
      displayName: '  UI/UX: 客服? <v2>*. ',
      managed: true,
      agentConversationId: 'conv-1',
    });
    assert.equal(created.ok, true);
    assert.equal(created.profile.displayName, 'UI/UX: 客服? <v2>*.');

    const rejected = store.create({
      workspaceId: '22222222-2222-4222-8222-222222222222',
      displayName: ' \u200b\x07 ',
      managed: true,
      agentConversationId: 'conv-2',
    });
    assert.deepEqual(rejected, { ok: false, code: 'INVALID_NAME' });
  } finally {
    rmSync(rootDir, { recursive: true, force: true });
  }
});
