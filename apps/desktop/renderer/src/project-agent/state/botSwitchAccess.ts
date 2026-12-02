import type { BotAccessPolicyResult } from '@peer-agent/protocol';
import { botSwitchViewCache, type BotSwitchSlot } from './botSwitchViewCache';

const accessRank = { restricted_local: 0, ask_before_local: 1, session_local: 2, full_local: 3 };

export function beginBotSwitchAccessRead(slot: BotSwitchSlot) {
  const previous = slot.read('access')?.value?.policy;
  const ticket = slot.begin('access');
  return {
    commit(result: BotAccessPolicyResult) {
      if (!ticket.current()) return;
      if (!result.ok) { ticket.fail(result.code); return; }
      const policy = result.policy;
      if (policy && previous && policy.revision < previous.revision) { ticket.fail(); return; }
      if (policy && (policy.workspaceId !== slot.workspaceId || policy.conversationId !== slot.conversationId)
        || previous && (!policy || accessRank[policy.accessLevel] < accessRank[previous.accessLevel])) {
        botSwitchViewCache.evict(slot.workspaceId);
        return;
      }
      ticket.commit(result);
    },
    fail: () => ticket.fail(),
  };
}
