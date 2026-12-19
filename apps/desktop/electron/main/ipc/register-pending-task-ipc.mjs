function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createPendingTaskIpcRegistrations({ pendingTask, bridge, workspaceRoot } = {}) {
  const src = pendingTask || (bridge ? {
    write: (t = {}) => bridge.pendingTaskWrite(t, workspaceRoot),
    consume: () => bridge.pendingTaskConsume(workspaceRoot),
    peek: () => bridge.pendingTaskPeek(workspaceRoot),
    clear: bridge.pendingTaskClear,
  } : null);
  const ports = {
    write: assertFunction(src?.write, 'pendingTask.write'),
    consume: assertFunction(src?.consume, 'pendingTask.consume'),
    peek: assertFunction(src?.peek, 'pendingTask.peek'),
    clear: assertFunction(src?.clear, 'pendingTask.clear'),
  };

  return Object.freeze([
    owner('pending-task-ipc', (ipc) => {
      ipc.handle('pending-task:write', (_event, task = {}) => ports.write(task));
      ipc.handle('pending-task:consume', () => ports.consume());
      ipc.handle('pending-task:peek', () => ports.peek());
      ipc.handle('pending-task:clear', () => ports.clear());
    }),
  ]);
}
