import type { BotAccessPolicyResult } from '@peer-agent/protocol';
import { botSwitchViewCache, type BotSwitchSlot } from './botSwitchViewCache.ts';

const accessRank = { restricted_local: 0, ask_before_local: 1, session_local: 2, full_local: 3 };

export function beginBotSwitchAccessRead(slot: BotSwitchSlot, isSelected?: () => boolean) {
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
      if (previous && policy && accessRank[policy.accessLevel] < accessRank[previous.accessLevel]) {
        botSwitchViewCache.evict(slot.workspaceId);
        // The selected view can start a cold generation under the confirmed
        // lower policy. Eviction fences all reads from the prior policy.
        if (isSelected?.()) {
          botSwitchViewCache.visit(slot);
          slot.begin('access').commit(result);
        }
        return;
      }
      ticket.commit(result);
    },
    fail: () => ticket.fail(),
  };
}
