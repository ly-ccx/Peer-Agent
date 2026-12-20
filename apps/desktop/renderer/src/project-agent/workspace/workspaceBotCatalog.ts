import { clientApi } from '../../clientApi';

export async function readWorkspaceBotCatalog() {
  const result = await clientApi.projectAgentList();
  if (!result.ok) throw new Error(result.code);
  return result.items ?? [];
}
