function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(owner, register) {
  return Object.freeze({ owner, register });
}

export function createHostIpcRegistrations({ os, host, shell } = {}) {
  const getStartupPermissions = assertFunction(
    os?.getStartupPermissions,
    'os.getStartupPermissions',
  );
  const restartHost = assertFunction(host?.restart, 'host.restart');
  const shellPorts = {
    openPath: assertFunction(shell?.openPath, 'shell.openPath'),
    listEditors: assertFunction(shell?.listEditors, 'shell.listEditors'),
    setDefaultEditor: assertFunction(shell?.setDefaultEditor, 'shell.setDefaultEditor'),
  };

  return Object.freeze([
    owner('os-ipc', (ipc) => {
      ipc.handle('os:startup-permissions', () => getStartupPermissions());
    }),
    owner('host-ipc', (ipc) => {
      ipc.handle('host:restart', (_event, payload = {}) => restartHost(payload));
    }),
    owner('shell-ipc', (ipc) => {
      ipc.handle('shell:open-path', (_event, payload = {}) => shellPorts.openPath(payload));
      ipc.handle('shell:editors:list', () => shellPorts.listEditors());
      ipc.handle('shell:editors:set-default', (_event, payload = {}) =>
        shellPorts.setDefaultEditor(payload?.editorId));
    }),
  ]);
}
