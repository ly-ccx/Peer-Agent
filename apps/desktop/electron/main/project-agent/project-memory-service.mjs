/** Native Core owns memory reads, writes, and policy receipts. */
import { writeFileSync } from 'node:fs';

function fail(code) {
  return { ok: false, code };
}

function markdown(items) {
  const lines = ['# 记忆', ''];
  for (const item of items) {
    lines.push(`## ${item.kind} · ${item.trust} · ${item.id}`, '', item.text, '');
  }
  return `${lines.join('\n')}\n`;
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
    const format = payload.format === 'markdown' ? 'markdown' : 'json';
    const picked = await showSaveDialog({
      title: '导出记忆',
      defaultPath: format === 'markdown' ? 'memory.md' : 'memory.json',
    });
    if (!picked || picked.canceled || typeof picked.filePath !== 'string' || !picked.filePath) {
      return fail('CANCELLED');
    }
    const listed = await list({ workspaceId: payload.workspaceId, status: 'active' });
    if (!listed.ok) return listed;
    if (!listed.policy?.useMemory || listed.policy.rootStatus.readOnly) return fail('memory_disabled');
    const body = format === 'markdown'
      ? markdown(listed.items)
      : `${JSON.stringify(listed.items, null, 2)}\n`;
    writeFileSync(picked.filePath, body, 'utf8');
    return { ok: true, path: picked.filePath, format };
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
