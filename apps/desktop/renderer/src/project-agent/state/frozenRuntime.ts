import type { RuntimeFrozenIdentity } from '@peer-agent/protocol';

import type { BotConversationViewRow } from './botReplyContinuity';

export type RuntimeBadgeIdentity = Pick<RuntimeFrozenIdentity, 'runRuntimeKind' | 'manifestId'>;

export function readRuntimeIdentity(raw: unknown): RuntimeBadgeIdentity | undefined {
  if (!raw || typeof raw !== 'object' || !('runRuntimeKind' in raw)) return;
  const kind = raw.runRuntimeKind;
  if (kind !== 'peer' && kind !== 'codex' && kind !== 'claude_code' && kind !== 'acp') return;
  const manifestId = 'manifestId' in raw && typeof raw.manifestId === 'string' && raw.manifestId ? raw.manifestId : undefined;
  return manifestId ? { runRuntimeKind: kind, manifestId } : { runRuntimeKind: kind };
}

function rowRuntimeIdentity(row: BotConversationViewRow) {
  if (row.type === 'message') return row.message.meta.runtimeIdentity ?? row.processTurn?.meta.runtimeIdentity;
  if (row.type !== 'reply') return undefined;
  if (row.message?.meta.runtimeIdentity) return row.message.meta.runtimeIdentity;
  const turnId = row.message?.turnId || row.activity?.turnId;
  const turn = turnId
    ? row.messages.find(message => message.kind === 'agent_turn' && (message.turnId || message.id) === turnId)
    : row.messages.at(-1);
  return turn?.meta.runtimeIdentity;
}

export function conversationRuntimeKind(row: BotConversationViewRow) {
  return rowRuntimeIdentity(row)?.runRuntimeKind;
}

/** Product id frozen on the turn, so an ACP reply can still wear its official mark. */
export function conversationRuntimeManifestId(row: BotConversationViewRow): string | null {
  const identity = rowRuntimeIdentity(row);
  if (!identity?.runRuntimeKind || identity.runRuntimeKind === 'peer') return null;
  return identity.manifestId || identity.runRuntimeKind;
}
