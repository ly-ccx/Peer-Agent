function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createProjectMemoryIpcRegistrations({ memory } = {}) {
  const ports = {
    policy: assertFunction(memory?.policy, 'memory.policy'),
    list: assertFunction(memory?.list, 'memory.list'),
    candidatesList: assertFunction(memory?.candidatesList, 'memory.candidatesList'),
    candidatesResolve: assertFunction(memory?.candidatesResolve, 'memory.candidatesResolve'),
    proposeUndo: assertFunction(memory?.proposeUndo, 'memory.proposeUndo'),
    proposeRescope: assertFunction(memory?.proposeRescope, 'memory.proposeRescope'),
    learnedReceipt: assertFunction(memory?.learnedReceipt, 'memory.learnedReceipt'),
    pin: assertFunction(memory?.pin, 'memory.pin'),
    forget: assertFunction(memory?.forget, 'memory.forget'),
    purge: assertFunction(memory?.purge, 'memory.purge'),
    consolidate: assertFunction(memory?.consolidate, 'memory.consolidate'),
    restore: assertFunction(memory?.restore, 'memory.restore'),
    edit: assertFunction(memory?.edit, 'memory.edit'),
    exportMemory: assertFunction(memory?.exportMemory, 'memory.exportMemory'),
    setSwitches: assertFunction(memory?.setSwitches, 'memory.setSwitches'),
  };

  return Object.freeze([
    owner('project-memory-ipc', (ipc) => {
      ipc.handle('project-memory:list', (_event, payload) => ports.list(payload));
      ipc.handle('project-memory:policy', (_event, payload) => ports.policy(payload));
      ipc.handle('project-memory:pin', (_event, payload) => ports.pin(payload));
      ipc.handle('project-memory:forget', (_event, payload) => ports.forget(payload));
      ipc.handle('project-memory:purge', (_event, payload) => ports.purge(payload));
      ipc.handle('project-memory:consolidate', (_event, payload) => ports.consolidate(payload));
      ipc.handle('project-memory:restore', (_event, payload) => ports.restore(payload));
      ipc.handle('project-memory:edit', (_event, payload) => ports.edit(payload));
      ipc.handle('project-memory:export', (_event, payload) => ports.exportMemory(payload));
      ipc.handle('project-memory:candidates-list', (_event, payload) => ports.candidatesList(payload));
      ipc.handle('project-memory:candidates-resolve', (_event, payload) => ports.candidatesResolve(payload));
      ipc.handle('project-memory:propose-undo', (_event, payload) => ports.proposeUndo(payload));
      ipc.handle('project-memory:propose-rescope', (_event, payload) => ports.proposeRescope(payload));
      ipc.handle('project-memory:learned-receipt', (_event, payload) => ports.learnedReceipt(payload));
      ipc.handle('project-memory:set-switches', (_event, payload) => ports.setSwitches(payload));
    }),
  ]);
}
