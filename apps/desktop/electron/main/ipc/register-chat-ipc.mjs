function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createChatIpcRegistrations({ chat, goalRunner } = {}) {
  const ports = {
    send: assertFunction(chat?.send, 'chat.send'),
    startTask: assertFunction(chat?.startTask, 'chat.startTask'),
    abort: assertFunction(chat?.abort, 'chat.abort'),
    reattach: assertFunction(chat?.reattach, 'chat.reattach'),
    listActive: assertFunction(chat?.listActive, 'chat.listActive'),
    compact: assertFunction(chat?.compact, 'chat.compact'),
    getCompaction: assertFunction(chat?.getCompaction, 'chat.getCompaction'),
    contextRestored: assertFunction(chat?.contextRestored, 'chat.contextRestored'),
  };
  const runner = {
    getState: assertFunction(goalRunner?.getState, 'goalRunner.getState'),
    start: assertFunction(goalRunner?.start, 'goalRunner.start'),
    pause: assertFunction(goalRunner?.pause, 'goalRunner.pause'),
    resume: assertFunction(goalRunner?.resume, 'goalRunner.resume'),
    clear: assertFunction(goalRunner?.clear, 'goalRunner.clear'),
  };

  return [
    owner('chat-ipc', (ipc) => {
      ipc.handle('chat:send', (event, payload = {}) => ports.send(payload, event.sender));
      ipc.handle('chat:start-task', (event, payload = {}) => ports.startTask(payload, event.sender));
      ipc.handle('chat:abort', (_event, payload = {}) => ports.abort(payload));
      ipc.handle('chat:stream:reattach', (_event, payload = {}) => ports.reattach(payload));
      ipc.handle('chat:stream:list-active', () => ports.listActive());
      ipc.handle('chat:compact', (event, payload = {}) => ports.compact(payload, event.sender));
      ipc.handle('chat:compaction:get', (_event, payload = {}) => ports.getCompaction(payload));
      ipc.handle('chat:context:restored', (event, payload = {}) =>
        ports.contextRestored(payload, event.sender));
    }),
    owner('goalRunner-ipc', (ipc) => {
      ipc.handle('goalRunner:get-state', (_event, payload = {}) => runner.getState(payload));
      ipc.handle('goalRunner:start', (_event, payload = {}) => runner.start(payload));
      ipc.handle('goalRunner:pause', (_event, payload = {}) => runner.pause(payload));
      ipc.handle('goalRunner:resume', (_event, payload = {}) => runner.resume(payload));
      ipc.handle('goalRunner:clear', (_event, payload = {}) => runner.clear(payload));
    }),
  ];
}
