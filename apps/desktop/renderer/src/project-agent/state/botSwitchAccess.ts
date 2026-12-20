import type { BotAccessPolicyResult } from '@peer-agent/protocol';
import { botSwitchViewCache, directConversationViewCache, type BotSwitchSlot } from './botSwitchViewCache.ts';

const accessRank = { restricted_local: 0, ask_before_local: 1, session_local: 2, full_local: 3 } as const;

function rankOf(level: string | undefined): number {
  if (typeof level !== 'string' || !Object.hasOwn(accessRank, level)) return -1;
  return accessRank[level as keyof typeof accessRank];
}

export function beginBotSwitchAccessRead(slot: BotSwitchSlot, isSelected?: () => boolean) {
  const isDirectSlot = directConversationViewCache.lookup(slot) === slot;
  const ownerCache = isDirectSlot ? directConversationViewCache : botSwitchViewCache;
  const previous = slot.read('access')?.value?.policy;
  const ticket = slot.begin('access');
  return {
    commit(result: BotAccessPolicyResult) {
      if (!ticket.current()) return;
      if (!result.ok) { ticket.fail(result.code); return; }
      const policy = result.policy;
      if (policy && previous && policy.revision < previous.revision) { ticket.fail(); return; }
      if (policy && (policy.workspaceId !== slot.workspaceId || policy.conversationId !== slot.conversationId) || previous && !policy) {
        botSwitchViewCache.evict(slot.workspaceId);
        return;
      }
      if (previous && policy && rankOf(policy.accessLevel) < rankOf(previous.accessLevel)) {
        botSwitchViewCache.evict(slot.workspaceId);
        // The selected view can start a cold generation under the confirmed
        // lower policy. Eviction fences all reads from the prior policy.
        // Always re-visit into the slot's own cache (never cross-contaminate primary & direct caches).
        if (isSelected?.()) {
          ownerCache.visit(slot);
          slot.begin('access').commit(result);
        }
        return;
      }
      ticket.commit(result);
    },
    fail: () => ticket.fail(),
  };
}
