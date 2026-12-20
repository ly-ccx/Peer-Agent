import assert from 'node:assert/strict';
import test from 'node:test';
import { BOT_AVATAR_COLORS, BOT_AVATAR_HEADS, BOT_AVATAR_NECKS, BOT_AVATAR_SHAPES, generateAvatar, type BotAvatar } from '@peer-agent/protocol';
import { CAT_COAT_PICKER_ORDER, resolveCatAvatarConfig, resolveCatTheme, shuffleCatParts } from './botCatParts.ts';

test('the picker covers eight breeds and shares the theme backdrop across all eight', () => {
  assert.deepEqual([...CAT_COAT_PICKER_ORDER].sort(), [...BOT_AVATAR_SHAPES].sort());
  const breeds = BOT_AVATAR_SHAPES.map(shape => {
    const { coat, theme } = resolveCatAvatarConfig({ kind: 'generated', shape, color: '#55bac7', variant: 0 }, 'cat');
    assert.deepEqual(theme, { color: '#55bac7', accent: '#55bac7', bgLight: '#DCF3F6', bgDark: '#1F373B' });
    return coat.id;
  });
  assert.deepEqual(breeds, ['black', 'calico', 'ragdoll', 'tuxedo', 'blue', 'ginger', 'silver', 'siamese']);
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
  assert.equal(resolved.theme.color, '#55bac7');
  assert.equal(resolved.head, 'beret');
  assert.equal(resolved.neck, 'scarf');
  assert.equal(resolved.variant, generateAvatar(workspaceId).variant);
  assert.equal(resolveCatAvatarConfig({ ...legacy, variant: 3 }, workspaceId).coat.id, 'ginger');
  for (const invalid of [undefined, null, '', 'retired']) {
    const profile = { ...legacy, shape: 'retired', head: invalid, neck: invalid, variant: 0 } as unknown as BotAvatar;
    const config = resolveCatAvatarConfig(profile, workspaceId);
    assert.equal(config.coat.id, 'black');
    assert.equal(config.head, 'none');
    assert.equal(config.neck, 'none');
  }
});

test('all eight protocol colors resolve to the approved theme without changing the breed', () => {
  const avatar = { kind: 'generated', shape: 'square', variant: 0 } as const;
  const legacyColors = ['#2563eb', '#dc2626', '#d97706', '#059669', '#7c3aed', '#db2777', '#0891b2', '#4b5563'];
  const expected = [
    ['#5b7cfa', '#DFE8FF', '#243150'],
    ['#f06a5c', '#FFE3DF', '#482826'],
    ['#f2a93b', '#FFF0D6', '#45341E'],
    ['#5ab885', '#DCF4E7', '#1F3B2E'],
    ['#a47cf0', '#ECE2FF', '#34274B'],
    ['#ea72a5', '#FFE0EE', '#462535'],
    ['#55bac7', '#DCF3F6', '#1F373B'],
    ['#9e9b93', '#ECEBE7', '#30302E'],
  ];
  for (const [index, color] of BOT_AVATAR_COLORS.entries()) {
    const [accent, bgLight, bgDark] = expected[index]!;
    const resolved = resolveCatAvatarConfig({ ...avatar, color }, 'cat');
    assert.equal(resolved.coat.id, 'calico');
    assert.deepEqual(resolved.theme, { color, accent, bgLight, bgDark });
    assert.deepEqual(resolveCatTheme(legacyColors[index]!.toUpperCase()), resolved.theme);
  }
  assert.deepEqual(resolveCatTheme('retired'), resolveCatTheme(BOT_AVATAR_COLORS[0]));
});

test('shuffle reaches all 392 results at each coat and leaves the theme color out of the patch', () => {
  for (const current of CAT_COAT_PICKER_ORDER) {
    const outcomes = new Set<string>();
    const shapes = CAT_COAT_PICKER_ORDER.filter(shape => shape !== current);
    for (const [i, shape] of shapes.entries()) {
      for (const [j, head] of BOT_AVATAR_HEADS.entries()) {
        for (const [k, neck] of BOT_AVATAR_NECKS.entries()) {
          const draws = [(i + 0.5) / shapes.length, (j + 0.5) / BOT_AVATAR_HEADS.length, (k + 0.5) / BOT_AVATAR_NECKS.length];
          const patch = shuffleCatParts(current, () => draws.shift()!);
          assert.deepEqual(patch, { shape, head, neck });
          assert.deepEqual(draws, []);
          outcomes.add(JSON.stringify(patch));
        }
      }
    }
    assert.equal(outcomes.size, 392);
  }
  assert.equal(CAT_COAT_PICKER_ORDER.length * BOT_AVATAR_COLORS.length * BOT_AVATAR_HEADS.length * BOT_AVATAR_NECKS.length, 3584);
});
