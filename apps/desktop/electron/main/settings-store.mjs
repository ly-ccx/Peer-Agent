import { normalizeRoutingTarget } from '@peer-agent/protocol';
import { readFileRevision } from './file-revision.mjs';
import { existsSync, mkdirSync, readFileSync, renameSync, rmdirSync, unlinkSync, writeFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import path from 'node:path';
import { loadMigratedSettings, normalizeProjectAgentSettings, SETTINGS_MIGRATIONS } from '@peer-agent/runtime-node';
import { pathOf } from './data-store.mjs';

/**
 * 用户设置统一存储 —— `~/.peer-agent/settings.json`。
 *
 * 收口 renderer 侧设置（appearance / appMode / 后续新增），替代散落在 Chromium
 * localStorage 的做法，使其与 app 标识解耦、可随 ~/.peer-agent 一键迁移/导出。
 *
 * 结构为扁平命名空间，每类设置一个 key：
 *   { "appearance": {...}, "appMode": "work", ... }
 * 读整份 / 浅合并写；调用方（IPC）只传要变的那部分。
 *
 * settingsFile 可注入，便于单测隔离；默认走 data-store 注册中心的 pathOf('settings')。
 */
function sanitizeRuntimeModelRouting(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return undefined;
  const out = {};
  if (raw.tiers && typeof raw.tiers === 'object' && !Array.isArray(raw.tiers)) {
    const tiers = {};
    for (const tier of ['strong', 'fast', 'economy', 'vision']) {
      const binding = raw.tiers[tier];
      if (!binding || typeof binding !== 'object' || Array.isArray(binding)) continue;
      const clean = {};
      if (typeof binding.primary === 'string' && binding.primary.trim()) clean.primary = binding.primary.trim();
      if (Array.isArray(binding.fallbacks)) clean.fallbacks = binding.fallbacks.filter(v => typeof v === 'string' && v.trim());
      if (typeof binding.reasoningEffort === 'string' && binding.reasoningEffort.trim()) clean.reasoningEffort = binding.reasoningEffort.trim();
      if (typeof binding.fastMode === 'boolean') clean.fastMode = binding.fastMode;
      const primaryTarget = normalizeRoutingTarget(binding.primaryTarget);
      if (primaryTarget) clean.primaryTarget = primaryTarget;
      if (Array.isArray(binding.fallbackTargets)) clean.fallbackTargets = binding.fallbackTargets.map(normalizeRoutingTarget).filter(Boolean);
      if (clean.primary || primaryTarget) tiers[tier] = clean;
    }
    if (Object.keys(tiers).length > 0) out.tiers = tiers;
  }
  if (raw.roles && typeof raw.roles === 'object' && !Array.isArray(raw.roles)) {
    const roles = {};
    for (const role of ['project_agent', 'session_worker', 'explorer', 'verifier', 'visual_verifier', 'memory_curator', 'objective_probe', 'compactor', 'input_predictor']) {
      const setting = raw.roles[role];
      if (!setting || typeof setting !== 'object' || Array.isArray(setting)) continue;
      const clean = {};
      if (typeof setting.mode === 'string') clean.mode = setting.mode;
      if (typeof setting.tier === 'string') clean.tier = setting.tier;
      if (typeof setting.modelProviderId === 'string') clean.modelProviderId = setting.modelProviderId;
      if (Array.isArray(setting.pool)) clean.pool = setting.pool.filter(v => typeof v === 'string' && v.trim());
      if (Array.isArray(setting.savedAutoPool)) clean.savedAutoPool = setting.savedAutoPool.filter(v => typeof v === 'string' && v.trim());
      const target = normalizeRoutingTarget(setting.target);
      if (target && setting.mode === 'fixed') clean.target = target;
      if (setting.reasoningEffort === null || typeof setting.reasoningEffort === 'string') clean.reasoningEffort = setting.reasoningEffort;
      if (typeof setting.fastMode === 'boolean') clean.fastMode = setting.fastMode;
      if (clean.mode) roles[role] = clean;
    }
    if (Object.keys(roles).length > 0) out.roles = roles;
  }
  if (typeof raw.verifierPreferDifferentFamily === 'boolean') {
    out.verifierPreferDifferentFamily = raw.verifierPreferDifferentFamily;
  }
  if (typeof raw.dailySpendCapUsd === 'number' && Number.isFinite(raw.dailySpendCapUsd)) {
    out.dailySpendCapUsd = raw.dailySpendCapUsd;
  }
  if (raw.roleSpendCaps && typeof raw.roleSpendCaps === 'object' && !Array.isArray(raw.roleSpendCaps)) {
    const caps = {};
    for (const [key, value] of Object.entries(raw.roleSpendCaps)) {
      if (typeof value === 'number' && Number.isFinite(value)) caps[key] = value;
    }
    if (Object.keys(caps).length > 0) out.roleSpendCaps = caps;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function hasValidMemoryFields(document) {
  if (!Object.hasOwn(document, 'memory')) return true;
  const { memory } = document;
  return !!memory && typeof memory === 'object' && !Array.isArray(memory)
    && ['enabled', 'autoCurate', 'learnPreferences'].every(key =>
      !Object.hasOwn(memory, key) || typeof memory[key] === 'boolean');
}

function withoutRetiredShortcutSettings(settings) {
  const { quickChat: _quickChat, 'quick-chat': _legacyQuickChat, ...supported } = settings;
  const { shortcuts } = supported;
  if (shortcuts && typeof shortcuts === 'object' && !Array.isArray(shortcuts)) {
    const { quickChat: _shortcut, 'quick-chat': _legacyShortcut, ...rest } = shortcuts;
    if (Object.keys(rest).length > 0) supported.shortcuts = rest;
    else if (Object.keys(shortcuts).length > 0) delete supported.shortcuts;
  }
  return supported;
}

export function createSettingsStore({ settingsFile = pathOf('settings'), onChange = null } = {}) {
  let runtimePolicy;
  let cachedAll;
  // The native policy writer uses the same mkdir lock for settings.json CAS.
  function withSettingsLock(run) {
    const lock = `${settingsFile}.lock`;
    const deadline = Date.now() + 500;
    const wait = new Int32Array(new SharedArrayBuffer(4));
    for (;;) {
      try {
        mkdirSync(lock);
        break;
      } catch (error) {
        if (error.code !== 'EEXIST' || Date.now() >= deadline) throw error;
        Atomics.wait(wait, 0, 0, 5);
      }
    }
    try { return run(); } finally { rmdirSync(lock); }
  }

  function writeAll(obj) {
    const stage = `${settingsFile}.${randomUUID()}.tmp`;
    try {
      writeFileSync(stage, JSON.stringify(obj, null, 2), { encoding: 'utf8', flag: 'wx', mode: 0o600 });
      renameSync(stage, settingsFile);
      runtimePolicy = undefined;
      cachedAll = undefined;
    } finally {
      if (existsSync(stage)) unlinkSync(stage);
    }
  }

  const registryFile = path.join(path.dirname(settingsFile), 'projects', 'registry.json');
  function settingsCacheKey() {
    const settingsRev = readFileRevision(settingsFile);
    if (settingsRev === undefined) return undefined;
    const registryRev = readFileRevision(registryFile) ?? 'missing';
    return `${settingsRev}|${registryRev}`;
  }

  function getAll() {
    const cacheKey = settingsCacheKey();
    if (cacheKey === undefined) {
      cachedAll = undefined;
      return {};
    }
    if (cachedAll?.revision === cacheKey) {
      return structuredClone(cachedAll.value);
    }
    return withSettingsLock(() => {
      let stored;
      try { stored = JSON.parse(readFileSync(settingsFile, 'utf8')); } catch { return {}; }
      if (!stored || typeof stored !== 'object' || Array.isArray(stored)) return {};
      // Preserve invalid settings for Core diagnostics and explicit repair.
      if (!hasValidMemoryFields(stored)) return withoutRetiredShortcutSettings(stored);
      const migrated = withoutRetiredShortcutSettings(loadMigratedSettings(settingsFile));
      const postKey = settingsCacheKey();
      if (postKey !== undefined) {
        cachedAll = { revision: postKey, value: structuredClone(migrated) };
      }
      return migrated;
    });
  }

  // Runtime gates need fresh policy, not a repeated full workspace identity repair.
  // This projection cannot supply workspace/remote scope or permission truth.
  function getRuntimePolicy() {
    const revision = readFileRevision(settingsFile);
    if (revision !== undefined && runtimePolicy?.revision === revision) return structuredClone(runtimePolicy.value);
    let settings;
    try { settings = JSON.parse(readFileSync(settingsFile, 'utf8')); } catch { return {}; }
    if (!settings || typeof settings !== 'object' || Array.isArray(settings)) return {};
    const current = SETTINGS_MIGRATIONS.reduce((max, migration) => Math.max(max, migration.version), 0);
    if (!Number.isSafeInteger(settings.schemaVersion) || settings.schemaVersion < current) settings = getAll();
    const agent = normalizeProjectAgentSettings(settings.projectAgent);
    const modelRouting = sanitizeRuntimeModelRouting(settings.modelRouting);
    const value = {
      projectAgent: Object.fromEntries(['concurrency', 'proactivity', 'communicationStyle', 'quietHours', 'digestTime', 'interactiveResults']
        .map(key => [key, agent[key]])),
      ...(modelRouting ? { modelRouting } : {}),
    };
    if (revision !== undefined && settings.schemaVersion >= current && readFileRevision(settingsFile) === revision) {
      runtimePolicy = { revision, value };
      return structuredClone(value);
    }
    return value;
  }

  /** 浅合并写入（只覆盖传入的顶层 key），返回合并后的完整设置。 */
  function merge(partial) {
    if (!partial || typeof partial !== 'object' || Array.isArray(partial)) {
      return getAll();
    }
    const { memory: _nativePolicy, ...update } = withoutRetiredShortcutSettings(partial);
    const routing = update.modelRouting;
    if (routing?.roles && typeof routing.roles === 'object' && !Array.isArray(routing.roles)) {
      update.modelRouting = {
        ...routing,
        roles: Object.fromEntries(Object.entries(routing.roles).filter(([, setting]) => setting !== null)),
      };
    }
    mkdirSync(path.dirname(settingsFile), { recursive: true });
    const next = withSettingsLock(() => {
      if (existsSync(settingsFile)) {
        const stored = JSON.parse(readFileSync(settingsFile, 'utf8'));
        if (!stored || typeof stored !== 'object' || Array.isArray(stored) || !hasValidMemoryFields(stored)) {
          throw Error('invalid_memory_settings');
        }
      }
      const merged = { ...withoutRetiredShortcutSettings(loadMigratedSettings(settingsFile)), ...update };
      writeAll(merged);
      return merged;
    });
    if (typeof onChange === 'function') {
      try {
        onChange(update, next);
      } catch {
        // listener errors must not roll back persisted settings
      }
    }
    return next;
  }

  return { getAll, getRuntimePolicy, merge };
}
