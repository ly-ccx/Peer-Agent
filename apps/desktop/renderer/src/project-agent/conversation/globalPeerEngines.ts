/** Shared engine-list and handoff rules for project Bots and the global Peer. */

export function blankConversationLabel(zh: boolean) {
  return zh ? '使用其他引擎新开空白对话…' : 'Start a blank chat with another engine…';
}

export function handoffActionLabel(zh: boolean) {
  return zh ? '交接上下文到其他引擎…' : 'Hand off context to another engine…';
}

export function allowConversationHandoff(locked: boolean, handedOff: boolean) {
  return locked && !handedOff;
}

export function capsuleEngineListed(source: string, category: string) {
  return source !== 'catalog' || category === 'native_cli';
}

export function threadEngineEligible(
  source: string,
  selectable: boolean,
  instanceId: string,
  lockedInstanceId: string | undefined,
) {
  return source === 'configured' && selectable && instanceId !== lockedInstanceId;
}

export function engineMcpHint(category: string, mcpInjection: boolean, zh: boolean) {
  if (category === 'builtin' || mcpInjection) return '';
  return zh
    ? '此引擎不支持 MCP，仅可对话与读写沙箱文件'
    : 'This engine has no MCP. Chat and sandbox files only';
}
