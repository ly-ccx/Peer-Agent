import type { RuntimeFrozenIdentity } from '@peer-agent/protocol';

import type { BotConversationViewRow } from './botReplyContinuity';

export type RuntimeBadgeIdentity = Pick<RuntimeFrozenIdentity, 'runRuntimeKind'>;

export function readRuntimeIdentity(raw: unknown): RuntimeBadgeIdentity | undefined {
  if (!raw || typeof raw !== 'object' || !('runRuntimeKind' in raw)) return;
  const kind = raw.runRuntimeKind;
  if (kind === 'peer' || kind === 'codex' || kind === 'claude_code' || kind === 'acp') return { runRuntimeKind: kind };
}

export function conversationRuntimeKind(row: BotConversationViewRow) {
  if (row.type === 'message') return (row.message.meta.runtimeIdentity ?? row.processTurn?.meta.runtimeIdentity)?.runRuntimeKind;
  if (row.type !== 'reply') return;
  if (row.message?.meta.runtimeIdentity) return row.message.meta.runtimeIdentity.runRuntimeKind;
  const turnId = row.message?.turnId || row.activity?.turnId;
  const turn = turnId
    ? row.messages.find(message => message.kind === 'agent_turn' && (message.turnId || message.id) === turnId)
    : row.messages.at(-1);
  return turn?.meta.runtimeIdentity?.runRuntimeKind;
}
