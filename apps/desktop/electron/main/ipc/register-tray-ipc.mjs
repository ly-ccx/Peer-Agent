function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createTrayIpcRegistrations({ bridge } = {}) {
  if (!bridge || typeof bridge.snapshot !== 'function' || typeof bridge.act !== 'function' || typeof bridge.layout !== 'function') {
    throw new TypeError('tray IPC bridge requires snapshot, act, and layout');
  }
  return Object.freeze([
    owner('tray-ipc', (ipc) => {
      ipc.handle('tray:snapshot', () => bridge.snapshot());
      ipc.handle('tray:act', (_event, action) => bridge.act(action));
      ipc.on('tray:layout', (_event, payload) => bridge.layout(payload));
    }),
  ]);
}
