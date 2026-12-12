/** Copy and commit rules for a locked conversation whose runtime or queue cannot continue. */

export function unavailableRuntimeNote(diagnostic: string, zh: boolean): string {
  const removed = diagnostic === 'RUNTIME_INSTANCE_NOT_FOUND' || diagnostic === 'RUNTIME_INSTANCE_DISABLED';
  if (zh) {
    return removed
      ? '当前对话绑定的引擎实例已移除或停用，请交接上下文到新对话。'
      : '该引擎路径或配置已变更，已有外部会话无法直接沿用，请交接上下文到新对话。';
  }
  return removed
    ? 'The engine bound to this conversation was removed or disabled. Hand the context off to a new chat.'
    : 'The engine path or configuration changed, so the existing external session cannot continue. Hand the context off to a new chat.';
}

export function handoffCanDiscardQueued(blockers: readonly string[]): boolean {
  return blockers.length === 1 && blockers[0] === 'queued_input';
}

export function queuedInputHandoffNote(zh: boolean): string {
  return zh
    ? '源对话有尚未发送的排队输入；放弃后会继续交接，这些输入不会进入新对话。'
    : 'The source conversation has a queued input that has not been sent; discarding it continues the handoff, and those inputs will not enter the new chat.';
}
