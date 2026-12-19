/** Native Core owns memory reads, writes, export formatting, and policy receipts. */

function fail(code) {
  return { ok: false, code };
}

export function createProjectMemoryService({
  classicCoreBridge,
  showSaveDialog = async () => ({ canceled: true }),
  onChanged = null,
} = {}) {
  async function request(method, payload = {}, changed = false) {
    if (!classicCoreBridge?.isAvailable?.()) return fail('MEMORY_POLICY_UNAVAILABLE');
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId.trim() : '';
    if (!workspaceId) return fail('INVALID_WORKSPACE');
    const result = await classicCoreBridge[method]({ ...payload, workspaceId });
    if (changed && result?.ok) onChanged?.(workspaceId);
    return result ?? fail('MEMORY_POLICY_UNAVAILABLE');
  }

  const list = (payload) => request('projectMemoryList', payload);

  async function exportMemory(payload = {}) {
    if (!classicCoreBridge?.isAvailable?.()) return fail('MEMORY_POLICY_UNAVAILABLE');
    const workspaceId = typeof payload.workspaceId === 'string' ? payload.workspaceId.trim() : '';
    if (!workspaceId) return fail('INVALID_WORKSPACE');
    const format = payload.format === 'markdown' ? 'markdown' : 'json';
    const picked = await showSaveDialog({
      title: '导出记忆',
      defaultPath: format === 'markdown' ? 'memory.md' : 'memory.json',
    });
    if (!picked || picked.canceled || typeof picked.filePath !== 'string' || !picked.filePath) {
      return fail('CANCELLED');
    }
    const result = await classicCoreBridge.projectMemoryExport({
      workspaceId,
      format,
      targetPath: picked.filePath,
    });
    if (!result?.ok) return result ?? fail('MEMORY_POLICY_UNAVAILABLE');
    return { ok: true, path: result.path ?? picked.filePath, format: result.format ?? format };
  }

  return {
    policy: (payload) => request('projectMemoryPolicy', payload),
    list,
    candidatesList: (payload) => request('projectMemoryCandidatesList', payload),
    candidatesResolve: (payload) => request('projectMemoryCandidatesResolve', payload, true),
    proposeUndo: (payload) => request('projectMemoryProposeUndo', payload, true),
    proposeRescope: (payload) => request('projectMemoryProposeRescope', payload, true),
    learnedReceipt: (payload) => request('projectMemoryLearnedReceipt', payload),
    pin: (payload) => request('projectMemoryPin', payload, true),
    forget: (payload) => request('projectMemoryForget', payload, true),
    purge: (payload) => request('projectMemoryPurge', payload, true),
    consolidate: (payload) => request('projectMemoryConsolidate', payload, true),
    restore: (payload) => request('projectMemoryRestore', payload, true),
    edit: (payload) => request('projectMemoryEdit', payload, true),
    exportMemory,
    setSwitches: (payload) => request('projectMemorySetSwitches', payload),
  };
}
