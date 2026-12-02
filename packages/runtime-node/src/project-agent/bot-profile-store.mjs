import { withStoreFileLock } from '../store-file-lock.mjs';
/**
 * 机器人档案。真源是 projects/<workspaceId>/profile.json。
 * 不写 settings.workspaces。头像图片放在同一目录的 avatar.<ext>。
 * 「换一个」用 avatarSalt 重新生成；盐存在档案里，否则下次还会得到同一张图。
 */
import { randomUUID } from 'node:crypto';
import {
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import path from 'node:path';

import {
  isGlobalBotProfile,
  BOT_AVATAR_COLORS,
  BOT_AVATAR_HEADS,
  BOT_AVATAR_NECKS,
  BOT_AVATAR_SHAPES,
  resolveLegacyBotAvatarShape,
  generateAvatar,
} from '@peer-agent/protocol';

import { pathOf } from '../data-store.mjs';

const WORKSPACE_DIR = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;
const NAME_MAX = 40;
const AVATAR_BYTES = 1024 * 1024;
const IMAGE_EXT = new Set(['png', 'jpg', 'webp']);
const UNKNOWN_OUTCOME_TIERS = new Set(['ask', 'bot_verified']);

function fail(code) {
  return { ok: false, code };
}

export function isBotWorkspaceId(value) {
  return typeof value === 'string' && WORKSPACE_DIR.test(value);
}

/** 去掉控制字符和路径分隔符，最多 40 个字。空结果返回空串。 */
export function cleanDisplayName(value) {
  const stripped = String(value ?? '')
    .replace(/[\u0000-\u001f\u007f]/g, '')
    .replace(/[\\/]/g, '')
    .replace(/[\u200b-\u200f\u202a-\u202e]/g, '')
    .trim()
    .replace(/[. ]+$/g, '')
    .trim();
  return Array.from(stripped).slice(0, NAME_MAX).join('');
}

function stamp(now) {
  const value = now();
  if (value instanceof Date) return value.toISOString();
  return String(value);
}

function avatarFiles(dir) {
  return ['png', 'jpg', 'webp'].map((ext) => path.join(dir, `avatar.${ext}`));
}

function removeAvatarFiles(dir) {
  for (const file of avatarFiles(dir)) {
    if (existsSync(file)) rmSync(file);
  }
}

export function createBotProfileStore({
  rootDir = null,
  now = () => new Date(),
} = {}) {
  function projectsDir() {
    return rootDir ? path.join(rootDir, 'projects') : pathOf('projects');
  }

  function directory(workspaceId) {
    return path.join(projectsDir(), workspaceId);
  }

  function file(workspaceId) {
    return path.join(directory(workspaceId), 'profile.json');
  }

  function read(workspaceId) {
    if (!isBotWorkspaceId(workspaceId)) return null;
    const target = file(workspaceId);
    if (!existsSync(target)) return null;
    try {
      const parsed = JSON.parse(readFileSync(target, 'utf8'));
      if (!parsed || parsed.workspaceId !== workspaceId) return null;
      if (typeof parsed.displayName !== 'string' || !parsed.displayName) return null;
      if (!parsed.avatar || typeof parsed.avatar !== 'object') return null;
      return parsed;
    } catch {
      return null;
    }
  }

  function write(workspaceId, prepare) {
    const target = file(workspaceId);
    return withStoreFileLock(target, () => {
      const current = read(workspaceId);
      if (!current && existsSync(target)) throw Error('invalid_memory_profile');
      const profile = prepare(current);
      if (!profile) return null;
      const next = { ...profile };
      if (current && Object.hasOwn(current, 'kind')) next.kind = current.kind;
      else delete next.kind;
      if (isGlobalBotProfile(current) && (next.status !== 'active' || next.managed !== true || next.deletionCleanup)) {
        throw Error('BUILTIN_GLOBAL_BOT_PROTECTED');
      }
      // Profile edits outside the native owner use the same file lock and
      // preserve the native policy field from the latest committed document.
      if (current && Object.hasOwn(current, 'memoryEnabled')) {
        if (typeof current.memoryEnabled !== 'boolean') throw Error('invalid_memory_profile');
        next.memoryEnabled = current.memoryEnabled;
      } else delete next.memoryEnabled;
      const temporary = path.join(directory(workspaceId), `profile.${randomUUID()}.tmp`);
      try {
        writeFileSync(temporary, `${JSON.stringify(next, null, 2)}\n`, { encoding: 'utf8', flag: 'wx', mode: 0o600 });
        renameSync(temporary, target);
      } finally {
        if (existsSync(temporary)) rmSync(temporary);
      }
      return next;
    });
  }

  function generatedAvatar(workspaceId, salt) {
    const key = salt ? `${workspaceId}:${salt}` : workspaceId;
    return generateAvatar(key);
  }

  function generatedSignature(avatar, workspaceId) {
    if (avatar?.kind !== 'generated') return null;
    const variant = Number.isInteger(avatar.variant)
      ? avatar.variant
      : generateAvatar(workspaceId).variant;
    return `${avatar.shape}:${avatar.color}:${variant}`;
  }

  function occupiedAvatars(exceptWorkspaceId) {
    const occupied = new Set();
    let entries = [];
    try {
      entries = readdirSync(projectsDir(), { withFileTypes: true });
    } catch {
      return occupied;
    }
    for (const entry of entries) {
      if (!entry.isDirectory() || entry.name === exceptWorkspaceId || !isBotWorkspaceId(entry.name)) continue;
      const profile = read(entry.name);
      if (!profile || isGlobalBotProfile(profile) || profile.status === 'archived') continue;
      const signature = generatedSignature(profile.avatar, entry.name);
      if (signature) occupied.add(signature);
    }
    return occupied;
  }

  function chooseGeneratedAvatar(workspaceId, startSalt, { differentFrom = null, differentColor = null } = {}) {
    const occupied = occupiedAvatars(workspaceId);
    let numericSalt = Number.parseInt(String(startSalt || '0'), 10);
    if (!Number.isInteger(numericSalt) || numericSalt < 0) numericSalt = 0;
    for (let tries = 0; tries < 2048; tries += 1) {
      const avatarSalt = numericSalt === 0 ? '' : String(numericSalt);
      const avatar = generatedAvatar(workspaceId, avatarSalt);
      const signature = generatedSignature(avatar, workspaceId);
      if (!occupied.has(signature) && signature !== differentFrom && avatar.color !== differentColor) {
        return { avatar, avatarSalt };
      }
      numericSalt += 1;
    }
    return null;
  }

  function create({
    workspaceId,
    displayName,
    managed = false,
    agentConversationId,
    avatarSalt = '',
  }) {
    if (!isBotWorkspaceId(workspaceId)) return fail('INVALID_WORKSPACE');
    const name = cleanDisplayName(displayName);
    if (!name) return fail('INVALID_NAME');
    if (typeof agentConversationId !== 'string' || !agentConversationId.trim()) {
      return fail('CONVERSATION_REQUIRED');
    }
    const existing = read(workspaceId);
    if (existing) return { ok: true, profile: existing, created: false };
    const at = stamp(now);
    const selected = chooseGeneratedAvatar(workspaceId, avatarSalt);
    if (!selected) return fail('AVATAR_EXHAUSTED');
    const profile = {
      schemaVersion: 1,
      workspaceId,
      displayName: name,
      avatar: selected.avatar,
      avatarSalt: selected.avatarSalt,
      managed: managed === true,
      agentConversationId: agentConversationId.trim(),
      proactivity: 'inherit',
      autoHandoffOnPolicyAccept: false,
      modelPolicy: null,
      status: 'active',
      readmeOffer: null,
      familiarize: null,
      unknownOutcomePolicy: null,
      createdAt: at,
      updatedAt: at,
    };
    return { ok: true, profile: write(workspaceId, () => profile), created: true };
  }

  function save(profile) {
    if (!profile || !isBotWorkspaceId(profile.workspaceId)) return fail('INVALID_WORKSPACE');
    const current = read(profile.workspaceId);
    if (!current) return fail('NOT_FOUND');
    if (isGlobalBotProfile(current) && ((profile.status ?? current.status) !== 'active' || profile.managed === false || profile.deletionCleanup)) {
      return fail('BUILTIN_GLOBAL_BOT_PROTECTED');
    }
    const next = {
      ...current,
      ...profile,
      workspaceId: current.workspaceId,
      agentConversationId: current.agentConversationId,
      createdAt: current.createdAt,
      updatedAt: stamp(now),
    };
    return { ok: true, profile: write(next.workspaceId, () => next) };
  }

  function regenerateAvatar(workspaceId) {
    const current = read(workspaceId);
    if (!current) return fail('NOT_FOUND');
    const previous = Number.parseInt(String(current.avatarSalt || '0'), 10);
    const selected = chooseGeneratedAvatar(
      workspaceId,
      Number.isInteger(previous) && previous >= 0 ? previous + 1 : 1,
      {
        differentFrom: generatedSignature(current.avatar, workspaceId),
        differentColor: current.avatar?.kind === 'generated' ? current.avatar.color : null,
      },
    );
    if (!selected) return fail('AVATAR_EXHAUSTED');
    return save({
      ...current,
      avatarSalt: selected.avatarSalt,
      avatar: selected.avatar,
    });
  }

  function setAvatarColor(workspaceId, color) {
    if (!BOT_AVATAR_COLORS.includes(color)) return fail('INVALID_AVATAR_COLOR');
    const current = read(workspaceId);
    if (!current) return fail('NOT_FOUND');
    const base = current.avatar?.kind === 'generated'
      ? current.avatar
      : generatedAvatar(workspaceId, current.avatarSalt || '');
    const occupied = occupiedAvatars(workspaceId);
    const initialVariant = Number.isInteger(base.variant) ? base.variant : generateAvatar(workspaceId).variant;
    const visualShape = Number.isInteger(base.variant)
      ? base.shape
      : resolveLegacyBotAvatarShape(base.shape, initialVariant);
    const extras = {
      ...(base.head !== undefined ? { head: base.head } : {}),
      ...(base.neck !== undefined ? { neck: base.neck } : {}),
      ...(base.backdrop !== undefined ? { backdrop: base.backdrop } : {}),
    };
    for (const shape of [visualShape, ...BOT_AVATAR_SHAPES.filter((item) => item !== visualShape)]) {
      for (let offset = 0; offset < 32; offset += 1) {
        const avatar = { kind: 'generated', shape, color, variant: (initialVariant + offset) % 32, ...extras };
        if (!occupied.has(generatedSignature(avatar, workspaceId))) {
          return save({ ...current, avatar });
        }
      }
    }
    return fail('AVATAR_EXHAUSTED');
  }

  function setAvatarParts(workspaceId, parts) {
    if (!parts || typeof parts !== 'object' || Array.isArray(parts)) return fail('INVALID_AVATAR_PARTS');
    if (Object.keys(parts).some(key => !['shape', 'color', 'head', 'neck', 'backdrop'].includes(key))) return fail('INVALID_AVATAR_PARTS');
    if (parts.shape !== undefined && !BOT_AVATAR_SHAPES.includes(parts.shape)) return fail('INVALID_AVATAR_PARTS');
    if (parts.color !== undefined && !BOT_AVATAR_COLORS.includes(parts.color)) return fail('INVALID_AVATAR_COLOR');
    if (parts.head !== undefined && !BOT_AVATAR_HEADS.includes(parts.head)) return fail('INVALID_AVATAR_PARTS');
    if (parts.neck !== undefined && !BOT_AVATAR_NECKS.includes(parts.neck)) return fail('INVALID_AVATAR_PARTS');
    if (parts.backdrop !== undefined && typeof parts.backdrop !== 'boolean') return fail('INVALID_AVATAR_PARTS');
    if (!isBotWorkspaceId(workspaceId) || !existsSync(file(workspaceId))) return fail('NOT_FOUND');
    const profile = write(workspaceId, current => {
      if (!current) return null;
      const base = current.avatar?.kind === 'generated'
        ? current.avatar
        : generatedAvatar(workspaceId, current.avatarSalt || '');
      const initialVariant = Number.isInteger(base.variant) ? base.variant : generateAvatar(workspaceId).variant;
      const baseShape = Number.isInteger(base.variant)
        ? base.shape
        : resolveLegacyBotAvatarShape(base.shape, initialVariant);
      const nextHead = parts.head !== undefined ? parts.head : base.head;
      const nextNeck = parts.neck !== undefined ? parts.neck : base.neck;
      const nextBackdrop = parts.backdrop !== undefined ? parts.backdrop : base.backdrop;
      const avatar = {
        kind: 'generated',
        shape: parts.shape ?? baseShape,
        color: parts.color ?? base.color,
        variant: initialVariant,
        ...(nextHead !== undefined ? { head: nextHead } : {}),
        ...(nextNeck !== undefined ? { neck: nextNeck } : {}),
        ...(nextBackdrop !== undefined ? { backdrop: nextBackdrop } : {}),
      };
      return { ...current, avatar, updatedAt: stamp(now) };
    });
    return profile ? { ok: true, profile } : fail('NOT_FOUND');
  }

  function installAvatar(workspaceId, sourcePath) {
    const current = read(workspaceId);
    if (!current) return fail('NOT_FOUND');
    if (typeof sourcePath !== 'string' || !sourcePath.trim()) return fail('INVALID_IMAGE');
    let info;
    try {
      info = statSync(sourcePath);
    } catch {
      return fail('INVALID_IMAGE');
    }
    if (!info.isFile() || info.size <= 0 || info.size > AVATAR_BYTES) return fail('INVALID_IMAGE');
    const ext = imageExtension(sourcePath);
    if (!ext) return fail('INVALID_IMAGE');
    const dir = directory(workspaceId);
    mkdirSync(dir, { recursive: true });
    removeAvatarFiles(dir);
    const target = path.join(dir, `avatar.${ext}`);
    copyFileSync(sourcePath, target);
    return save({
      ...current,
      avatar: { kind: 'image', ref: `avatar.${ext}` },
    });
  }

  function readAvatar(workspaceId) {
    const profile = read(workspaceId);
    if (!profile) return fail('NOT_FOUND');
    const ref = profile.avatar?.kind === 'image' ? profile.avatar.ref : null;
    const mime = ref === 'avatar.png' ? 'image/png'
      : ref === 'avatar.jpg' ? 'image/jpeg'
        : ref === 'avatar.webp' ? 'image/webp' : null;
    if (!mime) return fail('INVALID_IMAGE');
    const target = path.join(directory(workspaceId), ref);
    try {
      const info = lstatSync(target);
      if (!info.isFile() || info.size <= 0 || info.size > AVATAR_BYTES) return fail('INVALID_IMAGE');
      if (imageExtension(target) !== ref.slice('avatar.'.length)) return fail('INVALID_IMAGE');
      return { ok: true, mime, bytes: readFileSync(target) };
    } catch {
      return fail('INVALID_IMAGE');
    }
  }

  /** ADR 127: absent policy means ask. A stored tier this build does not know is refused, not silently downgraded. */
  function readUnknownOutcomePolicy(workspaceId) {
    const profile = read(workspaceId);
    if (!profile) return fail('NOT_FOUND');
    const stored = profile.unknownOutcomePolicy;
    const binding = { workspaceId, agentConversationId: profile.agentConversationId };
    if (stored === null || stored === undefined) return { ok: true, policy: { ...binding, tier: 'ask' } };
    if (!stored || typeof stored !== 'object' || !UNKNOWN_OUTCOME_TIERS.has(stored.tier)
      || typeof stored.policyId !== 'string' || !stored.policyId
      || !Number.isSafeInteger(stored.revision) || stored.revision < 1
      || typeof stored.updatedAt !== 'string' || !stored.updatedAt) return fail('UNKNOWN_OUTCOME_POLICY_UNSUPPORTED');
    return { ok: true, policy: { ...binding, tier: stored.tier, policyId: stored.policyId, revision: stored.revision,
      ...(typeof stored.delegatedAt === 'string' && stored.delegatedAt ? { delegatedAt: stored.delegatedAt } : {}), updatedAt: stored.updatedAt } };
  }

  /** ADR 127 host-only setter. Delegation (ask → bot_verified) stamps delegatedAt once; revocation keeps the policy identity. */
  function setUnknownOutcomePolicy(workspaceId, { tier } = {}) {
    if (!UNKNOWN_OUTCOME_TIERS.has(tier)) return fail('INVALID_UNKNOWN_OUTCOME_TIER');
    const current = read(workspaceId);
    if (!current) return fail('NOT_FOUND');
    const stored = current.unknownOutcomePolicy && typeof current.unknownOutcomePolicy === 'object' ? current.unknownOutcomePolicy : null;
    if (stored && !UNKNOWN_OUTCOME_TIERS.has(stored.tier)) return fail('UNKNOWN_OUTCOME_POLICY_UNSUPPORTED');
    const at = stamp(now);
    const delegatedAt = stored?.tier !== 'bot_verified' && tier === 'bot_verified' ? at : stored?.delegatedAt;
    const policy = {
      tier,
      policyId: stored?.policyId || `policy-${randomUUID()}`,
      revision: (stored?.revision || 0) + 1,
      ...(delegatedAt ? { delegatedAt } : {}),
      updatedAt: at,
    };
    const saved = save({ ...current, unknownOutcomePolicy: policy });
    return saved.ok ? { ok: true, policy: saved.profile.unknownOutcomePolicy } : saved;
  }

  return {
    file,
    read,
    create,
    save,
    regenerateAvatar,
    setAvatarColor,
    setAvatarParts,
    installAvatar,
    readAvatar,
    generatedAvatar,
    readUnknownOutcomePolicy,
    setUnknownOutcomePolicy,
  };
}

function imageExtension(file) {
  let header;
  try {
    header = readFileSync(file).subarray(0, 16);
  } catch {
    return null;
  }
  if (header.length >= 8 && header[0] === 0x89 && header[1] === 0x50 && header[2] === 0x4e && header[3] === 0x47) {
    return 'png';
  }
  if (header.length >= 3 && header[0] === 0xff && header[1] === 0xd8 && header[2] === 0xff) return 'jpg';
  if (header.length >= 12 && header.toString('ascii', 0, 4) === 'RIFF' && header.toString('ascii', 8, 12) === 'WEBP') {
    return 'webp';
  }
  return IMAGE_EXT.has(path.extname(file).slice(1).toLowerCase()) ? null : null;
}
