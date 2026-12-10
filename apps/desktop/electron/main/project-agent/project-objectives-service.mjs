const WORKSPACE_ID = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;
function isMemoryWorkspaceId(value) {
  return typeof value === 'string' && WORKSPACE_ID.test(value);
}

/** Project objectives IPC service: delegates all objective reads and mutations to Rust Peer Core. */
export function createProjectObjectivesService({
  classicCoreBridge = null,
  enabled = () => true,
  holdsLease = () => true,
  onAppendedMessage = null,
  onChanged = null,
} = {}) {
  function list(payload) {
    if (!isMemoryWorkspaceId(payload?.workspaceId)) return { ok: false, code: 'INVALID_WORKSPACE' };
    if (!classicCoreBridge?.isAvailable?.()) return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
    return classicCoreBridge.projectObjectivesList({ workspaceId: payload.workspaceId });
  }
  function command(method, payload = {}) {
    const { workspaceId, objectiveId, requestId } = payload;
    if (!isMemoryWorkspaceId(workspaceId) || typeof objectiveId !== 'string' || typeof requestId !== 'string' || !requestId || requestId.length > 200) {
      return { ok: false, code: 'INVALID_INPUT' };
    }
    if (!enabled()) return { ok: false, code: 'PROJECT_AGENT_DISABLED' };
    if (!classicCoreBridge?.isAvailable?.()) return { ok: false, code: 'RUNTIME_UNAVAILABLE' };
    if (!holdsLease(workspaceId)) return { ok: false, code: 'NOT_HOST' };
    const call = method === 'update' ? classicCoreBridge.projectObjectivesUpdate
      : method === 'pause' ? classicCoreBridge.projectObjectivesPause
        : method === 'resume' ? classicCoreBridge.projectObjectivesResume
          : classicCoreBridge.projectObjectivesDelete;
    return call(payload).then((res) => {
      if (!res?.ok) return res ?? { ok: false, code: 'INVALID_INPUT' };
      if (res.appendedMessage && res.conversationId) {
        onAppendedMessage?.({ conversationId: res.conversationId, message: res.appendedMessage });
      }
      onChanged?.(workspaceId);
      return { ok: true, item: res.item, ...(res.replayed ? { replayed: true } : {}) };
    });
  }
  return {
    list,
    update: p => command('update', p),
    pause: p => command('pause', p),
    resume: p => command('resume', p),
    delete: p => command('close', p),
  };
}
