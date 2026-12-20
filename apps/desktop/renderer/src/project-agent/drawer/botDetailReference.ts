import type { ResourceDetailRef } from '../../workbench/resourceDetailState';
import type { BotInspect } from './agentProcess';

export function botDetailReference(workspaceId: string, inspect: BotInspect | null): ResourceDetailRef {
  if (inspect?.evidence) return { workspaceId, kind: 'evidence', evidenceRef: inspect.evidence.evidenceRef, replyId: inspect.replyId };
  if (inspect?.replyThreadId) return { workspaceId, kind: 'reply_thread', replyThreadId: inspect.replyThreadId };
  if (inspect?.replyId) return { workspaceId, kind: 'reply', replyId: inspect.replyId };
  if (inspect) return { workspaceId, kind: 'process' };
  return { workspaceId, kind: 'bot' };
}
