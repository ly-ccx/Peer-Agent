import path from 'node:path';

/** Bind document reads to the current Desktop registries and active Session reader. */
export function createBotDocumentSources({ getSettings, getProjectAccess }) {
  return {
    // Use O(1) readIdentity (profile + path only) instead of full directory.get() which projects messages/sessions/approvals.
    getWorkspace: workspaceId => {
      const dir = getProjectAccess()?.directory;
      return dir?.readIdentity ? dir.readIdentity(workspaceId) : dir?.get(workspaceId);
    },
    getTaskSession: sessionId => {
      const access = getProjectAccess();
      return access?.getSessionAsync?.(sessionId) ?? access?.getSession?.(sessionId);
    },
    getKnownRoots: () => {
      const settings = getSettings();
      const workspaces = Array.isArray(settings.workspaces) ? settings.workspaces : [];
      const registered = getProjectAccess()?.directory?.workspacePaths?.() ?? [];
      const roots = [...workspaces.map(item => typeof item === 'string' ? item : item?.path), settings.activeWorkspace, ...registered];
      return [...new Set(roots.filter(value => typeof value === 'string' && path.isAbsolute(value) && !/[\u0000-\u001f]/.test(value)).map(value => path.resolve(value)))];
    },
  };
}
