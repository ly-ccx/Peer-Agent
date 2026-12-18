/**
 * Agent 启动时的 macOS 必需系统权限探测（与「导入 Chrome 会话」解耦）。
 *
 * 当前必需项：
 * - Full Disk Access（完全磁盘访问）：Agent 读写用户受保护目录、本地工件、浏览器数据等的前置能力。
 *
 * 探测策略：对若干 TCC 保护目录做只读 readdir；任一存在且 EPERM/EACCES → blocked。
 * 不依赖用户是否安装 Chrome。
 */

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/**
 * @typedef {{
 *   id: string,
 *   status: 'ok' | 'missing' | 'blocked' | 'warn' | 'unsupported' | 'info',
 *   title: string,
 *   detail: string,
 *   action?: 'open_full_disk_access' | 'none',
 *   path?: string,
 * }} StartupPermissionCheck
 */

/**
 * @param {string} targetPath
 * @param {{ fsImpl?: { readdirSync?: Function } }} [options]
 */
export function probeProtectedDirectory(targetPath, options = {}) {
  const fsImpl = options.fsImpl || fs;
  try {
    fsImpl.readdirSync(targetPath);
    return { status: 'ok', code: null, path: targetPath };
  } catch (err) {
    const code = err && typeof err === 'object' && 'code' in err ? String(err.code) : null;
    if (code === 'ENOENT') return { status: 'missing', code, path: targetPath };
    if (code === 'EPERM' || code === 'EACCES') return { status: 'blocked', code, path: targetPath };
    return { status: 'blocked', code: code || 'unknown', path: targetPath };
  }
}

/**
 * 返回用于 FDA 探测的受保护路径列表（存在性因用户环境而异）。
 * @param {{ homeDir?: string }} [options]
 */
export function listFullDiskAccessProbePaths(options = {}) {
  const home = options.homeDir || os.homedir();
  return [
    path.join(home, 'Library', 'Application Support', 'com.apple.TCC'),
    path.join(home, 'Library', 'Safari'),
    path.join(home, 'Library', 'Mail'),
    path.join(home, 'Library', 'Cookies'),
    path.join(home, 'Library', 'Accounts'),
    path.join(home, 'Library', 'Application Support', 'CallHistoryDB'),
  ];
}

/**
 * 构建启动时 OS 权限快照。
 * @param {{
 *   platform?: string,
 *   isZh?: boolean,
 *   homeDir?: string,
 *   fsImpl?: object,
 *   includeDragTarget?: boolean,
 * }} [options]
 */
export function buildStartupOsPermissions(options = {}) {
  const platform = options.platform || process.platform;
  const isZh = options.isZh !== false;
  /** @type {StartupPermissionCheck[]} */
  const checks = [];
  /** @type {StartupPermissionCheck[]} */
  const required = [];

  if (platform !== 'darwin') {
    const item = {
      id: 'platform',
      status: /** @type {const} */ ('unsupported'),
      title: isZh ? '系统平台' : 'Platform',
      detail: isZh
        ? '启动必需权限检测目前仅针对 macOS。'
        : 'Startup required-permission checks currently target macOS only.',
      action: /** @type {const} */ ('none'),
    };
    checks.push(item);
    return {
      ok: true,
      blocked: false,
      platform,
      checks,
      required: [],
      openFullDiskAccessSupported: false,
      guidance: {
        fullDiskAccess: isZh
          ? '非 macOS 无需完全磁盘访问引导。'
          : 'Full Disk Access guidance is not required on this platform.',
      },
    };
  }

  checks.push({
    id: 'platform',
    status: 'ok',
    title: isZh ? '系统平台' : 'Platform',
    detail: isZh ? 'macOS 可用。' : 'macOS is supported.',
    action: 'none',
  });

  const probePaths = listFullDiskAccessProbePaths({ homeDir: options.homeDir });
  let anyExisting = false;
  let anyReadable = false;
  let anyBlocked = false;
  /** @type {string[]} */
  const blockedPaths = [];
  /** @type {string[]} */
  const readablePaths = [];

  for (const p of probePaths) {
    const probe = probeProtectedDirectory(p, options);
    if (probe.status === 'missing') continue;
    anyExisting = true;
    if (probe.status === 'ok') {
      anyReadable = true;
      readablePaths.push(p);
    } else {
      anyBlocked = true;
      blockedPaths.push(p);
    }
  }

  /** @type {StartupPermissionCheck} */
  let fdaCheck;
  if (anyBlocked) {
    fdaCheck = {
      id: 'full-disk-access',
      status: 'blocked',
      title: isZh ? '完全磁盘访问（Agent 必需）' : 'Full Disk Access (required for Agent)',
      detail: isZh
        ? `系统拒绝读取受保护目录（如 ${blockedPaths[0] || '~/Library/...'}）。Peer Agent 需要完全磁盘访问才能可靠读写本机工作区与用户数据。请到「系统设置 → 隐私与安全性 → 完全磁盘访问权限」中允许本应用，然后完全退出并重启。`
        : `The system blocked reading protected directories (e.g. ${blockedPaths[0] || '~/Library/...'}). Peer Agent needs Full Disk Access to reliably work with local workspace and user data. Grant it in System Settings → Privacy & Security → Full Disk Access, then fully quit and relaunch.`,
      action: 'open_full_disk_access',
      path: blockedPaths[0],
    };
  } else if (anyReadable) {
    fdaCheck = {
      id: 'full-disk-access',
      status: 'ok',
      title: isZh ? '完全磁盘访问（Agent 必需）' : 'Full Disk Access (required for Agent)',
      detail: isZh
        ? `已能读取系统受保护目录（例如 ${readablePaths[0]}）。`
        : `Protected directories are readable (e.g. ${readablePaths[0]}).`,
      action: 'none',
      path: readablePaths[0],
    };
  } else if (!anyExisting) {
    // 探测目标目录均不存在：无法用 EPERM 证伪。保守：不挡启动，但给出 info。
    fdaCheck = {
      id: 'full-disk-access',
      status: 'info',
      title: isZh ? '完全磁盘访问（Agent 必需）' : 'Full Disk Access (required for Agent)',
      detail: isZh
        ? '本机未找到常见受保护目录样本，无法自动判定。若后续读写用户数据失败，请手动开启完全磁盘访问。'
        : 'No common protected directories were found to probe. If later file access fails, grant Full Disk Access manually.',
      action: 'open_full_disk_access',
    };
  } else {
    fdaCheck = {
      id: 'full-disk-access',
      status: 'blocked',
      title: isZh ? '完全磁盘访问（Agent 必需）' : 'Full Disk Access (required for Agent)',
      detail: isZh
        ? '无法确认完全磁盘访问状态，请手动开启。'
        : 'Could not confirm Full Disk Access; please grant it manually.',
      action: 'open_full_disk_access',
    };
  }

  checks.push(fdaCheck);
  if (fdaCheck.status === 'blocked' || fdaCheck.status === 'warn') {
    required.push(fdaCheck);
  }

  const blocked = required.some((c) => c.status === 'blocked')
    || checks.some((c) => c.status === 'blocked' && c.action === 'open_full_disk_access');

  const result = {
    ok: true,
    blocked,
    platform,
    checks,
    required: blocked ? checks.filter((c) => c.status === 'blocked' || c.action === 'open_full_disk_access') : [],
    openFullDiskAccessSupported: true,
    guidance: {
      fullDiskAccess: isZh
        ? '系统设置 → 隐私与安全性 → 完全磁盘访问权限 → 允许 Peer Agent → 完全退出并重启。列表不会自动出现 App，需拖入。'
        : 'System Settings → Privacy & Security → Full Disk Access → allow Peer Agent → fully quit and relaunch. Apps never auto-appear; drag the app into the list.',
    },
  };

  if (options.includeDragTarget !== false) {
    try {
      result.dragTarget = resolveFullDiskAccessDragTarget(options);
    } catch {
      result.dragTarget = { ok: false, error: 'drag_target_failed' };
    }
  }

  return result;
}

/**
 * 解析“拖到完全磁盘访问列表”的目标 App/.app 路径。
 * @param {{ platform?: string, appGetPath?: (name: string) => string, execPath?: string, resourcesPath?: string, existsSync?: (p: string) => boolean }} [options]
 */
export function resolveFullDiskAccessDragTarget(options = {}) {
  const platform = options.platform || process.platform;
  if (platform !== 'darwin') {
    return { ok: false, error: 'unsupported_platform' };
  }
  const existsSync = options.existsSync || ((target) => {
    try { return fs.existsSync(target); } catch { return false; }
  });
  const execPath = options.execPath || process.execPath;
  const resourcesPath = options.resourcesPath || process.resourcesPath || '';
  let appPath = '';
  try {
    appPath = options.appGetPath ? options.appGetPath('exe') : '';
  } catch {
    appPath = '';
  }
  const candidates = [];
  const pushCandidate = (raw, kind) => {
    if (!raw || typeof raw !== 'string') return;
    const normalized = path.resolve(raw);
    let bundle = normalized;
    const marker = `${path.sep}Contents${path.sep}MacOS${path.sep}`;
    const idx = normalized.lastIndexOf(marker);
    if (idx > 0) {
      bundle = normalized.slice(0, idx);
    } else if (normalized.endsWith('.app')) {
      bundle = normalized;
    }
    if (!candidates.some((c) => c.path === bundle)) {
      candidates.push({ path: bundle, kind });
    }
  };
  pushCandidate(appPath, 'app_get_path_exe');
  pushCandidate(execPath, 'process_exec_path');
  if (resourcesPath) {
    const maybeApp = path.resolve(resourcesPath, '..', '..');
    if (maybeApp.endsWith('.app')) pushCandidate(maybeApp, 'resources_path_app');
  }

  for (const item of candidates) {
    if (existsSync(item.path)) {
      const name = path.basename(item.path).replace(/\.app$/i, '') || 'Peer Agent';
      return {
        ok: true,
        appPath: item.path,
        displayName: name,
        kind: item.kind,
        isPackagedApp: item.path.endsWith('.app'),
      };
    }
  }
  return {
    ok: false,
    error: 'app_path_not_found',
    candidates: candidates.map((c) => c.path),
  };
}

/**
 * 打开 macOS「完全磁盘访问权限」设置页（尽力而为）。
 * @param {{ shellOpenExternal?: (url: string) => Promise<void> }} [options]
 */
export async function openFullDiskAccessSettings(options = {}) {
  const openExternal = options.shellOpenExternal;
  if (typeof openExternal !== 'function') {
    return { ok: false, error: 'shell_open_unavailable' };
  }
  const candidates = [
    'x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles',
    'x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles',
    'x-apple.systempreferences:com.apple.preference.security?Privacy',
  ];
  /** @type {Error|null} */
  let lastErr = null;
  for (const url of candidates) {
    try {
      await openExternal(url);
      return { ok: true, url };
    } catch (err) {
      lastErr = err instanceof Error ? err : new Error(String(err));
    }
  }
  return { ok: false, error: lastErr?.message || 'open_settings_failed' };
}

/** Build full startup OS permissions payload including resolved macOS FDA drag icon. */
export async function buildStartupOsPermissionsPayload({
  platform = process.platform, app, execPath = process.execPath, resourcesPath = process.resourcesPath,
  resolveDragTarget, resolveDragIconDataUrl,
}) {
  try {
    const snapshot = buildStartupOsPermissions({
      platform, includeDragTarget: true, appGetPath: (n) => app.getPath(n), execPath, resourcesPath,
    });
    const dragTarget = snapshot.dragTarget || resolveDragTarget();
    const iconDataUrl = dragTarget?.ok && dragTarget.appPath ? await resolveDragIconDataUrl(dragTarget.appPath) : null;
    return {
      ...snapshot,
      dragTarget: dragTarget?.ok
        ? { ok: true, appPath: dragTarget.appPath, displayName: dragTarget.displayName, kind: dragTarget.kind, isPackagedApp: dragTarget.isPackagedApp, iconDataUrl }
        : { ok: false, error: dragTarget?.error || 'app_path_not_found' },
    };
  } catch (error) {
    return { ok: false, blocked: true, checks: [], required: [], error: error?.message || 'startup_permissions_failed' };
  }
}
