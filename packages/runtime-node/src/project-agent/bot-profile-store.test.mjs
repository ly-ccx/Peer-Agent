import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { BOT_AVATAR_COLORS, generateAvatar } from '@peer-agent/protocol';

import { cleanDisplayName, createBotProfileStore } from './bot-profile-store.mjs';

function tempRoot() {
  return mkdtempSync(path.join(os.tmpdir(), 'b2-12-profile-'));
}

test('名字去掉控制字符和路径分隔符，并且不超过 40 个字', () => {
  assert.equal(cleanDisplayName('a/b\\c\u0000d'), 'abcd');
  assert.equal(cleanDisplayName('  笔记. '), '笔记');
  assert.equal(cleanDisplayName(''), '');
  const long = '项'.repeat(50);
  assert.equal(Array.from(cleanDisplayName(long)).length, 40);
});

test('头像由工作区 id 决定，换一个会带盐重新生成', () => {
  const root = tempRoot();
  try {
    const workspaceId = '11111111-1111-4111-8111-111111111111';
    const store = createBotProfileStore({
      rootDir: root,
      now: () => new Date('2026-09-27T00:00:00.000Z'),
    });
    const created = store.create({
      workspaceId,
      displayName: '演示',
      agentConversationId: 'conv-1',
    });
    assert.equal(created.ok, true);
    assert.deepEqual(created.profile.avatar, generateAvatar(workspaceId));
    const again = store.create({
      workspaceId,
      displayName: '另一个名字',
      agentConversationId: 'conv-2',
    });
    assert.equal(again.created, false);
    assert.equal(again.profile.displayName, '演示');
    assert.equal(again.profile.agentConversationId, 'conv-1');
    const rotated = store.regenerateAvatar(workspaceId);
    assert.equal(Number(rotated.profile.avatarSalt) > 0, true);
    assert.notEqual(rotated.profile.avatar.color, created.profile.avatar.color);
    assert.deepEqual(rotated.profile.avatar, generateAvatar(`${workspaceId}:${rotated.profile.avatarSalt}`));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('新建和换一个不会与现有生成头像使用相同组合', () => {
  const root = tempRoot();
  try {
    const signature = (avatar) => `${avatar.shape}:${avatar.color}:${avatar.variant}`;
    const seen = new Map();
    let pair = null;
    for (let index = 0; index < 5000 && !pair; index += 1) {
      const id = `collision-${index}`;
      const key = signature(generateAvatar(id));
      const first = seen.get(key);
      if (first) pair = [first, id];
      else seen.set(key, id);
    }
    assert.ok(pair, 'fixture should find a deterministic generated collision');
    const store = createBotProfileStore({ rootDir: root });
    const first = store.create({ workspaceId: pair[0], displayName: '甲', agentConversationId: 'conv-a' });
    const second = store.create({ workspaceId: pair[1], displayName: '乙', agentConversationId: 'conv-b' });
    assert.equal(first.ok, true);
    assert.equal(second.ok, true);
    assert.notEqual(signature(first.profile.avatar), signature(second.profile.avatar));
    assert.notEqual(second.profile.avatarSalt, '');
    const rotated = store.regenerateAvatar(pair[0]);
    assert.equal(rotated.ok, true);
    assert.notEqual(signature(rotated.profile.avatar), signature(second.profile.avatar));
    assert.notEqual(signature(rotated.profile.avatar), signature(first.profile.avatar));
    assert.deepEqual(store.read(pair[1]).avatar, second.profile.avatar);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('选色保留造型并持久化，上传图片后选色会恢复生成头像', () => {
  const root = tempRoot();
  try {
    const workspaceId = 'colorful-bot';
    const store = createBotProfileStore({ rootDir: root });
    const original = store.create({ workspaceId, displayName: '彩色', agentConversationId: 'conv-color' }).profile.avatar;
    const color = BOT_AVATAR_COLORS.find((item) => item !== original.color);
    const colored = store.setAvatarColor(workspaceId, color);
    assert.equal(colored.ok, true);
    assert.deepEqual(colored.profile.avatar, { ...original, color });
    assert.deepEqual(store.read(workspaceId).avatar, colored.profile.avatar);
    assert.equal(store.setAvatarColor(workspaceId, '#123456').code, 'INVALID_AVATAR_COLOR');
    assert.deepEqual(store.read(workspaceId).avatar, colored.profile.avatar);
    const png = path.join(root, 'color-src.png');
    writeFileSync(png, Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00]));
    assert.equal(store.installAvatar(workspaceId, png).ok, true);
    assert.equal(store.setAvatarColor(workspaceId, color).profile.avatar.kind, 'generated');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('选色遇到已有造型组合时换表情，避免两个机器人完全相同', () => {
  const root = tempRoot();
  try {
    const store = createBotProfileStore({ rootDir: root });
    const first = store.create({ workspaceId: 'first-color-bot', displayName: '甲', agentConversationId: 'conv-a' }).profile;
    const second = store.create({ workspaceId: 'second-color-bot', displayName: '乙', agentConversationId: 'conv-b' }).profile;
    const alternate = BOT_AVATAR_COLORS.find((item) => item !== first.avatar.color);
    store.save({ ...second, avatar: { ...first.avatar, color: alternate } });
    const result = store.setAvatarColor(second.workspaceId, first.avatar.color);
    assert.equal(result.ok, true);
    assert.equal(result.profile.avatar.color, first.avatar.color);
    assert.equal(result.profile.avatar.shape, first.avatar.shape);
    assert.notEqual(result.profile.avatar.variant, first.avatar.variant);
    assert.deepEqual(store.read(first.workspaceId).avatar, first.avatar);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('旧版无表情编号的头像选色后保留屏幕上的轮廓', () => {
  const root = tempRoot();
  try {
    const workspaceId = 'legacy-color-bot';
    const store = createBotProfileStore({ rootDir: root });
    const profile = store.create({ workspaceId, displayName: '旧头像', agentConversationId: 'conv-legacy' }).profile;
    store.save({ ...profile, avatar: { kind: 'generated', shape: 'square', color: '#dc2626' } });
    const oldVariant = generateAvatar(workspaceId).variant;
    const expectedShape = ['circle', 'square', 'pill', 'arch', 'hex', 'diamond', 'triangle', 'star'][(1 + oldVariant) % 8];
    const result = store.setAvatarColor(workspaceId, BOT_AVATAR_COLORS[3]);
    assert.equal(result.ok, true);
    assert.equal(result.profile.avatar.shape, expectedShape);
    assert.equal(result.profile.avatar.variant, oldVariant);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('模块化小猫工坊部件更新校验合法性、保留未改动部件并持久化', () => {
  const root = tempRoot();
  try {
    const workspaceId = 'modular-cat-bot';
    const store = createBotProfileStore({ rootDir: root });
    store.create({ workspaceId, displayName: '混搭猫', agentConversationId: 'conv-cat' });

    const customized = store.setAvatarParts(workspaceId, {
      shape: 'diamond',
      color: '#55bac7',
      head: 'glasses',
      neck: 'bowtie',
      backdrop: false,
    });
    assert.equal(customized.ok, true);
    assert.equal(customized.profile.avatar.shape, 'diamond');
    assert.equal(customized.profile.avatar.color, '#55bac7');
    assert.equal(customized.profile.avatar.head, 'glasses');
    assert.equal(customized.profile.avatar.neck, 'bowtie');
    assert.equal(customized.profile.avatar.backdrop, false);

    // Partial color patch preserves coat, headwear, neckwear, and backdrop.
    const recolored = store.setAvatarParts(workspaceId, { color: '#f36d63' });
    assert.equal(recolored.ok, true);
    assert.equal(recolored.profile.avatar.shape, 'diamond');
    assert.equal(recolored.profile.avatar.color, '#f36d63');
    assert.equal(recolored.profile.avatar.head, 'glasses');
    assert.equal(recolored.profile.avatar.neck, 'bowtie');
    assert.equal(recolored.profile.avatar.backdrop, false);

    // Legacy setAvatarColor also preserves custom parts.
    const colorOnly = store.setAvatarColor(workspaceId, '#61b68c');
    assert.equal(colorOnly.ok, true);
    assert.equal(colorOnly.profile.avatar.color, '#61b68c');
    assert.equal(colorOnly.profile.avatar.head, 'glasses');
    assert.equal(colorOnly.profile.avatar.neck, 'bowtie');
    assert.equal(colorOnly.profile.avatar.backdrop, false);

    assert.equal(store.setAvatarParts(workspaceId, { head: 'wizard' }).code, 'INVALID_AVATAR_PARTS');
    for (const patch of [{ neck: 'chain' }, { neck: '' }, { neck: null }, { accessory: 'cape' }]) {
      assert.equal(store.setAvatarParts(workspaceId, patch).code, 'INVALID_AVATAR_PARTS');
      assert.deepEqual(store.read(workspaceId).avatar, colorOnly.profile.avatar);
    }
    assert.equal(store.setAvatarParts(workspaceId, { color: '#111111' }).code, 'INVALID_AVATAR_COLOR');
    assert.equal(store.setAvatarParts(workspaceId, { backdrop: 'yes' }).code, 'INVALID_AVATAR_PARTS');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('legacy variants and accessories survive partial edits and explicit none survives rereading', () => {
  const root = tempRoot();
  try {
    const workspaceId = 'legacy';
    const store = createBotProfileStore({ rootDir: root });
    const initial = store.create({ workspaceId, displayName: '旧头像', agentConversationId: 'conv-legacy' }).profile;
    const legacy = { kind: 'generated', shape: 'pill', color: '#0891b2', backdrop: false };
    for (const accessory of [undefined, null, '', 'retired', 'scarf']) {
      store.save({ ...initial, avatar: { ...legacy, neck: accessory } });
      const patch = store.setAvatarParts(workspaceId, { head: 'beret' });
      assert.deepEqual(patch.profile.avatar, {
        ...legacy, shape: 'star', variant: generateAvatar(workspaceId).variant, head: 'beret',
        ...(accessory !== undefined ? { neck: accessory } : {}),
      });
    }
    const cleared = store.setAvatarParts(workspaceId, { head: 'none', neck: 'none' }).profile;
    const renamed = store.save({ ...cleared, displayName: '重命名' }).profile;
    assert.deepEqual(store.read(workspaceId).avatar, renamed.avatar);
    assert.deepEqual(renamed.avatar, {
      ...legacy, shape: 'star', variant: generateAvatar(workspaceId).variant, head: 'none', neck: 'none',
    });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('上传只接受 png、jpg、webp，并且不超过 1 MB', () => {
  const root = tempRoot();
  try {
    const workspaceId = '22222222-2222-4222-8222-222222222222';
    const store = createBotProfileStore({ rootDir: root });
    store.create({
      workspaceId,
      displayName: '演示',
      agentConversationId: 'conv-1',
    });
    const png = path.join(root, 'avatar-src.png');
    writeFileSync(png, Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00]));
    const installed = store.installAvatar(workspaceId, png);
    assert.equal(installed.ok, true);
    assert.deepEqual(installed.profile.avatar, { kind: 'image', ref: 'avatar.png' });
    assert.equal(statSync(path.join(root, 'projects', workspaceId, 'avatar.png')).isFile(), true);
    const shown = store.readAvatar(workspaceId);
    assert.equal(shown.ok, true);
    assert.equal(shown.mime, 'image/png');
    assert.deepEqual(shown.bytes, readFileSync(png));
    const gif = path.join(root, 'avatar.gif');
    writeFileSync(gif, Buffer.from('GIF89a'));
    assert.equal(store.installAvatar(workspaceId, gif).code, 'INVALID_IMAGE');
    const huge = path.join(root, 'huge.png');
    writeFileSync(huge, Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      Buffer.alloc(1024 * 1024),
    ]));
    assert.equal(store.installAvatar(workspaceId, huge).code, 'INVALID_IMAGE');
    assert.equal(store.read(workspaceId).avatar.ref, 'avatar.png');
    assert.equal(store.readAvatar('../outside').code, 'NOT_FOUND');
    store.save({ ...store.read(workspaceId), avatar: { kind: 'image', ref: '../../avatar-src.png' } });
    assert.equal(store.readAvatar(workspaceId).code, 'INVALID_IMAGE');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('未知结果收口策略：缺省 ask，委托盖 delegatedAt，撤销保留身份，未知档位拒绝', () => {
  const root = tempRoot();
  try {
    const workspaceId = '22222222-2222-4222-8222-222222222222';
    let clock = 0;
    const store = createBotProfileStore({
      rootDir: root,
      now: () => new Date(`2026-11-09T00:0${clock++}:00.000Z`),
    });
    store.create({ workspaceId, displayName: '演示', agentConversationId: 'conv-1' });
    const initial = store.readUnknownOutcomePolicy(workspaceId);
    assert.equal(initial.ok, true);
    assert.equal(initial.policy.tier, 'ask');
    assert.equal(initial.policy.agentConversationId, 'conv-1');

    const delegated = store.setUnknownOutcomePolicy(workspaceId, { tier: 'bot_verified' });
    assert.equal(delegated.ok, true);
    assert.equal(delegated.policy.tier, 'bot_verified');
    assert.equal(delegated.policy.revision, 1);
    assert.equal(delegated.policy.delegatedAt, '2026-11-09T00:01:00.000Z');
    const policyId = delegated.policy.policyId;

    const revoked = store.setUnknownOutcomePolicy(workspaceId, { tier: 'ask' });
    assert.equal(revoked.policy.tier, 'ask');
    assert.equal(revoked.policy.revision, 2);
    assert.equal(revoked.policy.policyId, policyId);
    assert.equal(revoked.policy.delegatedAt, '2026-11-09T00:01:00.000Z', '撤销保留首次委托时间');

    const again = store.setUnknownOutcomePolicy(workspaceId, { tier: 'bot_verified' });
    assert.equal(again.policy.revision, 3);
    assert.equal(again.policy.delegatedAt, '2026-11-09T00:05:00.000Z', '再次委托盖新的 delegatedAt（save 另计一刻）');

    assert.equal(store.setUnknownOutcomePolicy(workspaceId, { tier: 'auto' }).code, 'INVALID_UNKNOWN_OUTCOME_TIER');
    assert.equal(store.readUnknownOutcomePolicy('missing').code, 'NOT_FOUND');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('档案里无法识别的策略档位被拒绝，而不是静默降级为 ask', () => {
  const root = tempRoot();
  try {
    const workspaceId = '33333333-3333-4333-8333-333333333333';
    const store = createBotProfileStore({ rootDir: root, now: () => new Date('2026-11-09T00:00:00.000Z') });
    store.create({ workspaceId, displayName: '演示', agentConversationId: 'conv-1' });
    const file = path.join(root, 'projects', workspaceId, 'profile.json');
    const profile = JSON.parse(readFileSync(file, 'utf8'));
    writeFileSync(file, JSON.stringify({ ...profile, unknownOutcomePolicy: { tier: 'auto', policyId: 'policy-x', revision: 1, updatedAt: '2026-11-09T00:00:00.000Z' } }, null, 2));
    assert.equal(store.readUnknownOutcomePolicy(workspaceId).code, 'UNKNOWN_OUTCOME_POLICY_UNSUPPORTED');
    assert.equal(store.setUnknownOutcomePolicy(workspaceId, { tier: 'ask' }).code, 'UNKNOWN_OUTCOME_POLICY_UNSUPPORTED');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
