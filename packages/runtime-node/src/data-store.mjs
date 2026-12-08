import { existsSync, mkdirSync, cpSync, writeFileSync, lstatSync, readFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/**
 * Peer Agent 统一数据根 —— `~/.peer-agent/`。
 *
 * 为什么不用 Electron `app.getPath('userData')`：那个路径绑 app 标识
 * （name/productName/appId），改名、升级、重装都可能换路径导致数据"消失"；
 * 且会跟 Chromium 运行时数据（Cache/Cookies/Local Storage/...）混在一起。
 *
 * `~/.peer-agent/` 是固定的、与 app 标识解耦的家目录。
 * 所有 Peer Agent 业务数据 + 后续配置（settings.json 等）+ 一键配置迁移都收口到这里，
 * 由本模块统一管理，不再让各 store 自己散拼路径。
 *
 * 本模块只依赖 os/fs/path（不 import electron），因此可被单测直接 import；
 * 迁移源（旧 userData）由调用方（main.mjs）传入，不在这里碰 app。
 */

/** 数据根，默认 ~/.peer-agent，可用 PEER_AGENT_HOME 覆盖（多环境 / 测试隔离）。 */
function resolveDataHome() {
  const override = process.env.PEER_AGENT_HOME;
  return override && override.trim()
    ? override.trim()
    : path.join(os.homedir(), '.peer-agent');
}

/**
 * 数据项注册中心 —— 持久化数据的唯一权威声明，也是迁移 / 一键导出的枚举依据。
 * 新增任何持久化数据（如后续的 settings.json）只在这里加一行。
 *
 * scope 语义（服务一键配置迁移/导出）：
 * - device   设备绑定，不应跨设备导出（token、设备身份）
 * - portable 可随用户迁移/导出（skill、设置、授权规则）
 * - cache    临时产物，不迁移不导出（可重建）
 */
export const DATA_STORE_ENTRIES = {
  auth:              { rel: 'auth',                    kind: 'dir',  scope: 'device'   },
  deviceIdentity:    { rel: 'device-identity.json',    kind: 'file', scope: 'device'   },
  computerUsePolicy: { rel: 'computer-use-policy.json', kind: 'file', scope: 'device' },
  daemonRemoteConfig:   { rel: 'remote-access.json', kind: 'file', scope: 'device', coreOwned: true },
  daemonRemoteIdentity: { rel: 'remote-access.identity', kind: 'file', scope: 'device', coreOwned: true },
  daemonRelaySecret:    { rel: 'remote-access-relay.key', kind: 'file', scope: 'device', coreOwned: true },
  daemonRelayCA:        { rel: 'remote-access-relay-ca.der', kind: 'file', scope: 'device', coreOwned: true },
  remoteBinding:     { rel: 'remote-binding.sqlite',  kind: 'file', scope: 'device'   },
  skills:            { rel: 'skills',                  kind: 'dir',  scope: 'portable' },
  mcpRegistry:       { rel: 'mcp-registry.json',       kind: 'file', scope: 'portable' },
  mcpCredentials:    { rel: 'mcp-credentials.json',    kind: 'file', scope: 'device'   },
  /** Browser Password manager（Phase 1）：条目 meta + safeStorage 密文，不跨设备导出。 */
  passwordVault:     { rel: 'browser-password-vault.json', kind: 'file', scope: 'device' },
  permissions:       { rel: 'permissions',             kind: 'dir',  scope: 'portable' },
  developerSettings: { rel: 'developer-settings.json', kind: 'file', scope: 'portable' },
  settings:          { rel: 'settings.json',           kind: 'file', scope: 'portable' },
  llmProviders:      { rel: 'llm-providers.json',      kind: 'file', scope: 'portable' },
  // Includes <conversationId>.tool-results/: immutable native tool-result content,
  // not cache or authorization; keep with its canonical conversation on export/recovery.
  conversations:     { rel: 'conversations',            kind: 'dir',  scope: 'portable' },
  usageRequests:     { rel: 'usage/requests.jsonl',    kind: 'file', scope: 'portable' },
  goalPlans:         { rel: 'goal-plans',               kind: 'dir',  scope: 'portable' },
  automations:       { rel: 'automations',              kind: 'dir',  scope: 'device'   },
  pendingTask:       { rel: 'pending-task.json',       kind: 'file', scope: 'device'   },
  // 任务系统通知回执 / attentionVersion（设备本地，冷启动不回放）
  taskNotificationReceipts: { rel: 'task-notification-receipts.json', kind: 'file', scope: 'device' },
  shellArtifacts:    { rel: 'shell-artifacts',         kind: 'dir',  scope: 'cache'    },
  toolArtifacts:     { rel: 'artifacts',               kind: 'dir',  scope: 'cache'    },
  promptSnapshots:   { rel: 'prompt-snapshots',        kind: 'dir',  scope: 'cache'    },
  memoryIndex:       { rel: 'cache/memory-index',     kind: 'dir',  scope: 'cache'    },
  readModels:        { rel: 'cache/read-models',      kind: 'dir',  scope: 'cache'    },
  // 稳定项目身份。注册表文件是 projects/registry.json，随设置一起迁移。
  // 项目记忆在 projects/<workspaceId>/memory/，目标定义与观察在 objectives/，不另开根。
  projects:          { rel: 'projects',                kind: 'dir',  scope: 'portable' },
  // 跨项目用户偏好。受治理格式通过 Core 显式导出和再接纳。
  userMemory:        { rel: 'memory',                  kind: 'dir',  scope: 'portable' },
  // 项目运行时事实（待批准、后续宿主租约）。设备本地，不随设置导出。
  // Includes coordination.jsonl, coordination-snapshot.json and protected checkpoints/<id>.json;
  // coordination-fence.json and .coordination-fence/ hold lease-owned writer-fence publication intents and unchanged old files.
  // recovery-action.json retains the local maintenance phase and pending hold count; v4 journal admission retains per-work/session holds.
  // coordination-recovery.json and .coordination-recovery/ retain device-local repair intents, original journals and reviewed fork receipts.
  // coordination-v2/baseline.jsonl plus the coordination.jsonl directory barrier fence repaired history from old binary writers.
  // coordination-v2/ retains immutable increment segments and the version fence; .read-models/ is rebuildable device-local indexing.
  // bot-access.sqlite and bot-access-imported.json bind policies and safe import provenance to this device.
  // these retain local work/delivery receipts and must never enter portable exports.
  // Includes per-project circuit-breaker/recovery state, memory-maintenance checkpoints, objective watch-state/probe-evidence reservations and delivery/execution cursors (device only).
  // input-drafts/<surface>.json and input-draft-blobs/<digest>.json retain device-local UI intent only; never model context or execution truth.
  // resource-edits/store.sqlite holds device-local text drafts, retained versions and modification receipts.
  // It is not portable configuration, permission truth, or an execution queue; recovery never starts writes.
  // execution-resources.sqlite (+ WAL/SHM) is device-local claim/hold authority; never export it.
  // Missing/corrupt state requires reconciliation, never deletion to unlock. Back up through SQLite.
  // interactive-results/store.sqlite (+ WAL/SHM) retains device-local immutable result/material objects,
  // publication receipts/outbox, version heads, UI state/writers and frozen followups. Never portable authority.
  // ADR 140 memory format, governance WAL, purge key and upgrade gate are device-local.
  projectRuntime:    { rel: 'project-runtime',         kind: 'dir',  scope: 'device'   },
  executionResources: { rel: 'project-runtime/execution-resources.sqlite', kind: 'file', scope: 'device' },
  matters:            { rel: 'project-runtime/matters.sqlite', kind: 'file', scope: 'device' },
  mattersWal:         { rel: 'project-runtime/matters.sqlite-wal', kind: 'file', scope: 'device' },
  mattersShm:         { rel: 'project-runtime/matters.sqlite-shm', kind: 'file', scope: 'device' },
  matterFiles:        { rel: 'project-runtime/matters', kind: 'dir', scope: 'device' },
};

const MATTER_DATABASE_FILE = /^matters\.sqlite(?:-(?:wal|shm|journal))?$/i;

const MEMORY_FORMAT = 'project-runtime/memory-format.json';
const MEMORY_LEGACY_FILES = ['items.jsonl', 'episodes.jsonl', 'candidates.jsonl', 'snapshots.jsonl', 'curator-clock.json'];
const MEMORY_FENCE = 'RC.46 memory is archived. Use a supported Peer Agent to access it.\n';
const WORKSPACE_UUID = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/i;

function lstatOptional(target) {
  try {
    const info = lstatSync(target);
    if (info.isSymbolicLink()) throw new Error('memory_path_escape');
    return info;
  } catch (error) {
    if (error?.code === 'ENOENT') return null;
    throw error;
  }
}

function readSmallJson(file, maximum) {
  const info = lstatOptional(file);
  if (!info) return null;
  if (!info.isFile() || info.size > maximum) throw new Error('invalid_memory_format');
  return JSON.parse(readFileSync(file, 'utf8'));
}

function hasLegacyDrift(root) {
  const projects = path.join(root, 'projects');
  const projectMetadata = lstatOptional(projects);
  if (projectMetadata && !projectMetadata.isDirectory()) return true;
  const registry = readSmallJson(path.join(projects, 'registry.json'), 16 * 1024 * 1024);
  const homes = [path.join(root, 'memory')];
  if (registry) {
    if (registry.schemaVersion !== 1 || !Array.isArray(registry.projects)) return true;
    const registered = new Set();
    for (const project of registry.projects) {
      const id = project?.workspaceId;
      if (typeof id !== 'string' || !WORKSPACE_UUID.test(id) || registered.has(id.toLowerCase())) return true;
      registered.add(id.toLowerCase());
      const directory = path.join(projects, id);
      const info = lstatOptional(directory);
      if (info && !info.isDirectory()) return true;
      homes.push(path.join(directory, 'memory'));
    }
  }
  for (const home of homes) {
    const info = lstatOptional(home);
    if (info && !info.isDirectory()) return true;
    for (const name of MEMORY_LEGACY_FILES) {
      const file = path.join(home, name);
      const old = lstatOptional(file);
      if (!old) continue;
      if (!old.isDirectory()) return true;
      const marker = path.join(file, '.peer-migrated-v16');
      const markerInfo = lstatOptional(marker);
      if (!markerInfo?.isFile() || markerInfo.size !== Buffer.byteLength(MEMORY_FENCE)
        || readFileSync(marker, 'utf8') !== MEMORY_FENCE) return true;
    }
  }
  return false;
}

/** Bootstrap projection of the device writer guard. Native Core enforces writes. */
export function readMemoryWriterGuard(root) {
  const result = (code, writerFloor = null) => ({ code, writerFloor, readOnly: code !== 'legacy' });
  let format;
  try {
    lstatOptional(root);
    const runtime = lstatOptional(path.join(root, 'project-runtime'));
    if (runtime && !runtime.isDirectory()) return result('invalid_memory_format');
    const marker = path.join(root, MEMORY_FORMAT);
    if (!lstatOptional(marker)) return result('legacy');
    format = readSmallJson(marker, 4096);
  } catch {
    return result('invalid_memory_format');
  }
  if (Number.isInteger(format?.writerFloor) && format.writerFloor > 16) {
    return result('memory_writer_floor_unsupported', format.writerFloor);
  }
  if (format?.writerFloor !== 16 || format.schemaVersion !== 1
    || typeof format.migrationId !== 'string' || !WORKSPACE_UUID.test(format.migrationId)
    || typeof format.updatedAt !== 'string' || !Number.isFinite(Date.parse(format.updatedAt))
    || !['inventory', 'quiesced', 'staged', 'checked', 'fenced', 'published'].includes(format.phase)
    || Object.keys(format).some((key) => !['writerFloor', 'schemaVersion', 'migrationId', 'updatedAt', 'phase'].includes(key))) {
    return result('invalid_memory_format');
  }
  if (format.phase !== 'published') return result('memory_migration_incomplete', 16);
  try {
    if (!hasLegacyDrift(root)) return result('legacy_memory_writer_fenced', 16);
  } catch {
    // An unreadable or linked path cannot establish a safe published root.
  }
  return result('legacy_drift_detected', 16);
}

function copyEntry(source, target, entry, managedMemory) {
  const filter = (current) => {
    const parts = path.relative(source, current).split(path.sep);
    if (entry.rel === 'project-runtime') {
      return !/^memory-(?:governance\.sqlite(?:-(?:wal|shm|journal))?|format\.json|purge\.key)$/i.test(parts[0])
        && !MATTER_DATABASE_FILE.test(parts[0])
        && parts[0] !== '.memory-upgrade';
    }
    if (entry.rel !== 'memory' && entry.rel !== 'projects') return true;
    if (lstatSync(current).isSymbolicLink()) return false;
    if (parts.some((part) => part.toLowerCase() === '_legacy')) return false;
    // Bulk copy carries ordinary project configuration. Managed memory needs
    // the same identity and credential admission used by Core compatibility I/O.
    if (managedMemory && entry.rel === 'memory') return false;
    if (managedMemory && entry.rel === 'projects' && parts[1]?.toLowerCase() === 'memory') return false;
    return !parts.some((part) => part === '.peer-migrated-v16');
  };
  cpSync(source, target, { recursive: true, force: true, filter });
}

/** 返回数据根并确保其存在。mkdir recursive 对已存在目录是 no-op，可安全多次调用。 */
export function getDataHome() {
  const home = resolveDataHome();
  mkdirSync(home, { recursive: true });
  return home;
}

/** 取某个数据项的绝对路径（目录型返回目录，文件型返回文件）。 */
export function pathOf(key) {
  const entry = DATA_STORE_ENTRIES[key];
  if (!entry) throw new Error(`[data-store] unknown entry: ${key}`);
  return path.join(getDataHome(), entry.rel);
}

/** 枚举数据项（可按 scope 过滤），供迁移 / 一键导出使用。 */
export function listEntries(filter = {}) {
  return Object.entries(DATA_STORE_ENTRIES)
    .filter(([, entry]) => !filter.scope || entry.scope === filter.scope)
    .map(([key, entry]) => ({ key, ...entry, path: path.join(getDataHome(), entry.rel) }));
}

/**
 * 一次性从旧 Electron userData 把业务数据搬到 ~/.peer-agent。
 *
 * - copy 不删：保留旧数据做回退，迁移出错不丢数据
 * - 幂等：目标已存在则跳过该项（靠 existsSync 判断，无需进程级 flag）
 * - 只搬 DATA_STORE_ENTRIES 里声明的项；Chromium 运行时数据不在其中，不迁
 */
export function migrateFromLegacy(legacyUserDataPath) {
  const home = getDataHome();
  if (!legacyUserDataPath || legacyUserDataPath === home) return { migrated: [] };

  const managedMemory = [home, legacyUserDataPath].some((root) => readMemoryWriterGuard(root).readOnly);
  const done = [];
  for (const [key, entry] of Object.entries(DATA_STORE_ENTRIES)) {
    if (entry.coreOwned || MATTER_DATABASE_FILE.test(path.basename(entry.rel))) continue;
    const from = path.join(legacyUserDataPath, entry.rel);
    const to = path.join(home, entry.rel);
    if (!(managedMemory && key === 'userMemory') && existsSync(from) && !existsSync(to)) {
      try {
        copyEntry(from, to, entry, managedMemory);
        done.push(key);
      } catch (error) {
        console.warn(`[data-store] migrate failed for ${key}:`, error?.message ?? error);
      }
    }
  }
  if (done.length > 0) {
    console.log('[data-store] migrated from legacy userData:', done.join(', '));
  }
  return { migrated: done };
}

/**
 * 一键导出：把 scope=portable 的数据项 copy 到目标目录（用户选定）。
 * 用于跨设备迁移/备份；device（token/设备身份）与 cache（临时产物）不导出。
 */
export function exportBundle(targetDir) {
  if (!targetDir) return { exported: [], targetDir: null };
  mkdirSync(targetDir, { recursive: true });
  const managedMemory = readMemoryWriterGuard(getDataHome()).readOnly;
  const exported = [];
  for (const entry of listEntries({ scope: 'portable' })) {
    if ((managedMemory && entry.key === 'userMemory') || !existsSync(entry.path)) continue;
    try {
      copyEntry(entry.path, path.join(targetDir, entry.rel), entry, managedMemory);
      exported.push(entry.key);
    } catch (error) {
      console.warn(`[data-store] export failed for ${entry.key}:`, error?.message ?? error);
    }
  }
  return { exported, targetDir };
}

/**
 * 一键导入：从来源目录把 portable 项恢复回 ~/.peer-agent（覆盖现有同名项）。
 * 只认 DATA_STORE_ENTRIES 里 portable 的项；来源目录里的其它内容忽略。
 */
export function importBundle(sourceDir) {
  if (!sourceDir) return { imported: [] };
  const home = getDataHome();
  if (existsSync(path.join(sourceDir, 'projects')) && !existsSync(path.join(home, 'project-runtime', 'bot-access.sqlite'))) {
    // Record before copying portable profiles/settings: an import is not legacy local Full authority.
    const runtime = path.join(home, 'project-runtime');
    mkdirSync(runtime, { recursive: true });
    writeFileSync(path.join(runtime, 'bot-access-imported.json'), JSON.stringify({ schemaVersion: 1, importedAt: new Date().toISOString() }));
  }
  const managedMemory = [home, sourceDir].some((root) => readMemoryWriterGuard(root).readOnly)
    || existsSync(path.join(sourceDir, 'memory-compat-report.json'));
  const imported = [];
  for (const entry of listEntries({ scope: 'portable' })) {
    const from = path.join(sourceDir, entry.rel);
    if ((managedMemory && entry.key === 'userMemory') || !existsSync(from)) continue;
    try {
      copyEntry(from, path.join(home, entry.rel), entry, managedMemory);
      imported.push(entry.key);
    } catch (error) {
      console.warn(`[data-store] import failed for ${entry.key}:`, error?.message ?? error);
    }
  }
  return { imported };
}
