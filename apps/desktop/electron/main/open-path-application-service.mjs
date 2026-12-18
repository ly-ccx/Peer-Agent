import { existsSync, realpathSync, statSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import path from 'node:path';
import { createEditorLaunchService } from './editor-launch-service.mjs';
import { createEditorPreferenceService } from './editor-preference-service.mjs';
import { planMacAppIconRead } from './mac-app-icon.mjs';

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function isWithin(root, target) {
  const relative = path.relative(root, target);
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

/**
 * 打开本地路径。三种打开方式：
 * - mode='auto'（默认）：交给系统默认程序（shell.openPath），失败兜底到 Finder。
 * - mode='editor'：交给指定编辑器（需注入 launchEditor）。
 * - mode='reveal'：直接在 Finder / 资源管理器中定位。
 *
 * 打开目标由 target 决定：
 * - target='self'（默认）：absPath 本身，可以是文件也可以是目录。
 * - target='parent'：absPath 所在目录（文件的父目录；若 absPath 本身是目录则取其自身）。
 *
 * 与旧行为的关系：目录不再依赖「openPath 失败后兜底 Finder」这种偶然行为，而是显式判定。
 */
export function createOpenPathApplicationService({
  openPath,
  showItemInFolder,
  launchEditor,
} = {}) {
  const open = assertFunction(openPath, 'openPath');
  const show = assertFunction(showItemInFolder, 'showItemInFolder');
  const launch = typeof launchEditor === 'function' ? launchEditor : null;

  return Object.freeze({
    async open({ absPath, workspaceRoot, target = 'self', mode = 'auto', editorId } = {}) {
      try {
        if (!absPath || typeof absPath !== 'string') {
          return { ok: false, reason: 'invalid_path' };
        }
        const normalized = path.normalize(absPath);
        if (!path.isAbsolute(normalized)) {
          return { ok: false, reason: 'not_absolute' };
        }
        const root = typeof workspaceRoot === 'string' && workspaceRoot ? path.resolve(workspaceRoot) : null;
        if (root && !isWithin(root, normalized)) return { ok: false, reason: 'out_of_workspace' };
        if (!existsSync(normalized)) {
          return { ok: false, reason: 'not_found' };
        }

        let isDirectory = false;
        try {
          isDirectory = statSync(normalized).isDirectory();
        } catch {
          isDirectory = false;
        }

        // 解析真正要打开的路径：'parent' 时取所在目录（目录自身即其所在目录）。
        let resolved = normalized;
        if (target === 'parent') {
          resolved = isDirectory ? normalized : path.dirname(normalized);
          isDirectory = true;
        } else if (target !== 'self') {
          return { ok: false, reason: 'invalid_target' };
        }

        if (root) {
          const physicalRoot = realpathSync(root);
          if (!isWithin(physicalRoot, realpathSync(normalized)) || !isWithin(root, resolved)
            || resolved !== normalized && !isWithin(physicalRoot, realpathSync(resolved))) return { ok: false, reason: 'out_of_workspace' };
        }

        const kind = isDirectory ? 'directory' : 'file';

        if (mode === 'reveal') {
          show(resolved);
          return { ok: true, kind, mode: 'reveal', path: resolved };
        }

        if (mode === 'editor') {
          if (!launch) return { ok: false, reason: 'editor_unavailable' };
          const result = await launch({ editorId, absPath: resolved });
          if (!result?.ok) {
            return {
              ok: false,
              reason: result?.reason || 'launch_failed',
              message: result?.message || '',
            };
          }
          return { ok: true, kind, mode: 'editor', editorId: result.editorId, path: resolved };
        }

        if (mode !== 'auto') {
          return { ok: false, reason: 'invalid_mode' };
        }

        const error = await open(resolved);
        if (error) {
          show(resolved);
          return { ok: true, fallback: 'show-in-folder' };
        }
        return { ok: true };
      } catch (error) {
        return { ok: false, reason: 'error', message: error?.message || String(error) };
      }
    },
  });
}

/** Class A OS editor detection, preference & path-opening bundle for Electron shell. */
export function createDesktopEditorOpenHost({ app, nativeImage, shell, settingsStore }) {
  const editorLaunchService = createEditorLaunchService({
    spawnDetached: (command, args) => new Promise((resolve) => {
      try {
        const child = spawn(command, args, { detached: true, stdio: 'ignore' });
        child.once('error', (error) => resolve({ ok: false, message: error?.message || '' }));
        child.unref();
        resolve({ ok: true });
      } catch (error) { resolve({ ok: false, message: error?.message || String(error) }); }
    }),
    readBundleId: (appPath) => {
      try {
        return execFileSync('defaults', ['read', `${appPath}/Contents/Info`, 'CFBundleIdentifier'], { encoding: 'utf8', timeout: 2000 }).trim() || null;
      } catch { return null; }
    },
    readAppIcon: async (appOrExePath) => {
      const plan = planMacAppIconRead(appOrExePath);
      if (plan.kind === 'none') return null;
      const toDataUrl = (img) => (img && typeof img.isEmpty === 'function' && !img.isEmpty() ? img.resize({ width: 32, height: 32 }).toDataURL() : null);
      try {
        return toDataUrl(plan.kind === 'file' ? nativeImage.createFromPath(plan.path) : await app.getFileIcon(plan.path, { size: 'normal' }));
      } catch { return null; }
    },
  });
  const editorPreferenceService = createEditorPreferenceService({
    getSettings: () => settingsStore.getAll(),
    mergeSettings: (patch) => settingsStore.merge(patch),
    detectEditors: () => editorLaunchService.detect(),
  });
  const openPathApplicationService = createOpenPathApplicationService({
    openPath: (target) => shell.openPath(target),
    showItemInFolder: (target) => shell.showItemInFolder(target),
    launchEditor: ({ editorId, absPath }) =>
      editorLaunchService.launch({ editorId: editorId || editorPreferenceService.resolve().defaultEditorId, absPath }),
  });
  return Object.freeze({
    openPath: (payload) => openPathApplicationService.open(payload),
    listEditors: async () => ({ ...editorPreferenceService.resolve(), editors: await editorLaunchService.detectWithIcons() }),
    setDefaultEditor: (editorId) => editorPreferenceService.setDefault(editorId),
  });
}
