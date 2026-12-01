import assert from 'node:assert/strict';
import test from 'node:test';
import { BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES, generateAvatar, type BotAvatar } from '@peer-agent/protocol';
import { CAT_COAT_PICKER_ORDER, botAvatarDisplayColor, resolveCatAvatarConfig } from './botCatParts.ts';

test('the picker covers eight breeds, each with a dedicated light and dark background', () => {
  assert.deepEqual([...CAT_COAT_PICKER_ORDER].sort(), [...BOT_AVATAR_SHAPES].sort());
  const backgrounds = BOT_AVATAR_SHAPES.map(shape => {
    const { coat } = resolveCatAvatarConfig({ kind: 'generated', shape, color: '#55bac7', variant: 0 }, 'cat');
    return [coat.id, coat.bgLight, coat.bgDark];
  });
  assert.deepEqual(backgrounds, [
    ['black', '#FFE2EC', '#442835'],
    ['calico', '#DCEBFF', '#2A384D'],
    ['ragdoll', '#E3F2FD', '#273A4A'],
    ['tuxedo', '#DFF4EA', '#243C33'],
    ['blue', '#FFF2CC', '#423922'],
    ['ginger', '#FFE8D6', '#473327'],
    ['silver', '#E8F5E9', '#253B2F'],
    ['siamese', '#EFE4FF', '#362B4A'],
  ]);
});

test('generated workspace identities stay deterministic and spread across all eight breeds', () => {
  const counts = new Map<string, number>();
  for (let i = 0; i < 512; i++) {
    const workspaceId = `avatar-workspace-${i}`;
    const generated = generateAvatar(workspaceId);
    const resolved = resolveCatAvatarConfig(generated, workspaceId);
    assert.deepEqual(resolveCatAvatarConfig(generateAvatar(workspaceId), workspaceId), resolved);
    counts.set(resolved.coat.id, (counts.get(resolved.coat.id) ?? 0) + 1);
  }
  assert.equal(counts.size, 8);
  for (const count of counts.values()) assert.ok(count >= 48 && count <= 80);
});

test('existing profiles keep their visual slot and normalized accent when variant or accessories are legacy', () => {
  const workspaceId = 'legacy';
  const legacy = {
    kind: 'generated', shape: 'pill', color: '#0891B2', head: 'beret', neck: 'scarf', backdrop: false,
  } as const;
  const resolved = resolveCatAvatarConfig(legacy, workspaceId);
  assert.equal(resolved.shape, 'star');
  assert.equal(resolved.color, '#55bac7');
  assert.equal(resolved.variant, generateAvatar(workspaceId).variant);
  assert.equal(resolveCatAvatarConfig({ ...legacy, variant: 3 }, workspaceId).coat.id, 'ginger');
  const unknown = { ...legacy, shape: 'retired', head: 'retired', neck: 'retired', variant: 0 } as unknown as BotAvatar;
  assert.equal(resolveCatAvatarConfig(unknown, workspaceId).coat.id, 'black');
});

test('changing the chat accent leaves the breed and its background intact', () => {
  const avatar = { kind: 'generated', shape: 'square', variant: 0 } as const;
  const baseline = resolveCatAvatarConfig({ ...avatar, color: '#2563eb' }, 'cat');
  assert.equal(botAvatarDisplayColor('#2563eb'), '#6474e5');
  for (const color of BOT_AVATAR_COLORS) {
    const resolved = resolveCatAvatarConfig({ ...avatar, color }, 'cat');
    assert.equal(resolved.color, color);
    assert.deepEqual(resolved.coat, baseline.coat);
  }
});
