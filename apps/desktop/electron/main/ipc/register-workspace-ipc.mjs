function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createWorkspaceIpcRegistrations({ workspace, searchFiles } = {}) {
  const ports = {
    list: assertFunction(workspace?.listWorkspaces, 'workspace.listWorkspaces'),
    ensureDefault: assertFunction(
      workspace?.ensureDefaultWorkspace,
      'workspace.ensureDefaultWorkspace',
    ),
    previewDefault: assertFunction(
      workspace?.previewDefaultWorkspace,
      'workspace.previewDefaultWorkspace',
    ),
    add: assertFunction(workspace?.addWorkspace, 'workspace.addWorkspace'),
    setActive: assertFunction(
      workspace?.setActiveWorkspace,
      'workspace.setActiveWorkspace',
    ),
    remove: assertFunction(workspace?.removeWorkspace, 'workspace.removeWorkspace'),
    update: assertFunction(workspace?.updateWorkspace, 'workspace.updateWorkspace'),
    addLinkedFolder: assertFunction(workspace?.addLinkedFolder, 'workspace.addLinkedFolder'),
    removeLinkedFolder: assertFunction(workspace?.removeLinkedFolder, 'workspace.removeLinkedFolder'),
    setPrimary: assertFunction(workspace?.setPrimaryFolder, 'workspace.setPrimaryFolder'),
    getInfo: assertFunction(workspace?.getWorkspaceInfo, 'workspace.getWorkspaceInfo'),
    searchFiles: typeof searchFiles === 'function'
      ? searchFiles
      : (typeof workspace?.searchFiles === 'function' ? workspace.searchFiles : null),
  };

  return Object.freeze([
    owner('workspace-ipc', (ipc) => {
      ipc.handle('workspace:list', () => ports.list());
      ipc.handle('workspace:ensure-default', () => ports.ensureDefault());
      ipc.handle('workspace:preview-default', () => ports.previewDefault());
      ipc.handle('workspace:add', (event, payload) => (
        payload === undefined ? ports.add(event.sender) : ports.add(event.sender, payload)
      ));
      ipc.handle('workspace:set-active', (_event, { path } = {}) => ports.setActive(path));
      ipc.handle('workspace:remove', (_event, { path } = {}) => ports.remove(path));
      ipc.handle('workspace:update', (_event, payload = {}) => ports.update(payload));
      ipc.handle('workspace:add-linked-folder', (event, payload = {}) => ports.addLinkedFolder(event.sender, payload));
      ipc.handle('workspace:remove-linked-folder', (_event, payload = {}) => ports.removeLinkedFolder(payload));
      ipc.handle('workspace:set-primary', (_event, payload = {}) => ports.setPrimary(payload));
      ipc.handle('workspace:info', (_event, { path } = {}) => ports.getInfo(path));
      ipc.handle('workspace:search-files', (_event, payload = {}) => {
        if (ports.searchFiles) return ports.searchFiles(payload);
        if (payload?.documentReference !== undefined) {
          return { ok: false, status: 'workspace_unavailable', scoped: true, files: [] };
        }
        return { ok: false, status: 'workspace_unavailable', files: [] };
      });
    }),
  ]);
}

export function createCoreWorkspaceService({ bridge, defaultWorkspacePath, chooseDirectory }) {
  return Object.freeze({
    listWorkspaces: bridge.workspaceList,
    ensureDefaultWorkspace: bridge.workspaceEnsureDefault,
    previewDefaultWorkspace: () => bridge.workspacePreviewDefault(defaultWorkspacePath),
    addWorkspace: async (sender, p = {}) => {
      const dir = p?.path?.trim() || await chooseDirectory(sender);
      return dir ? bridge.workspaceAdd(dir) : null;
    },
    setActiveWorkspace: bridge.workspaceSetActive,
    removeWorkspace: bridge.workspaceRemove,
    updateWorkspace: bridge.workspaceUpdate,
    addLinkedFolder: async (sender, p = {}) =>
      bridge.workspaceAddLinkedFolder({ ...p, folderPath: p?.folderPath?.trim() || await chooseDirectory(sender) }),
    removeLinkedFolder: bridge.workspaceRemoveLinkedFolder,
    setPrimaryFolder: bridge.workspaceSetPrimary,
    getWorkspaceInfo: bridge.workspaceInfo,
    searchFiles: bridge.workspaceSearchFiles,
  });
}
