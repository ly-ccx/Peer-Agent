import { clientApi } from '../../clientApi';
import { createBotDetailsReader } from './botModelState';
import { botSwitchViewCache } from './botSwitchViewCache';

// Opening a Bot starts a fresh read. A late-mounting consumer or the catalog
// notification from markRead can reuse that just-settled projection.
const load = createBotDetailsReader(async (workspaceId, valid) => {
  const slot = botSwitchViewCache.get(workspaceId);
  const request = slot?.begin('detail');
  try {
    const result = await clientApi.projectAgentGet({ workspaceId });
    if (valid() && slot && request?.current()) {
      const profile = result.profile ?? result.item?.profile;
      if (!result.ok) request.fail(result.code);
      else if (profile && (profile.workspaceId !== workspaceId || profile.agentConversationId !== slot.conversationId)) {
        botSwitchViewCache.evict(workspaceId);
      } else {
        slot.bindPath(result.path);
        const detail = { path: result.path, pathExists: result.pathExists, profile,
          item: result.item, modelOptions: result.modelOptions, modelViews: result.modelViews };
        if (!request.commit(detail)) slot.begin('detail').commit(detail);
      }
    }
    return result;
  } catch (error) {
    if (valid()) request?.fail();
    throw error;
  }
});

export const readBotDetails = Object.assign(
  (workspaceId: string, fresh = false): ReturnType<typeof clientApi.projectAgentGet> => {
    const recent = !fresh && botSwitchViewCache.get(workspaceId)?.recent('detail', 180);
    return recent ? Promise.resolve({ ok: true, ...recent }) : load(workspaceId, fresh);
  },
  { invalidate(workspaceId: string) {
    load.invalidate(workspaceId);
    botSwitchViewCache.get(workspaceId)?.expire('detail');
  } },
);
