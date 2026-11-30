const owner = (owner, register) => ({ owner, register });

export function createProviderSpendIpcRegistrations({ billingSync, readBudget, saveBudget }) {
  return [owner('provider-spend-ipc', (ipc) => {
      ipc.handle('usage:channel-budget', (_event, request) => readBudget(request));
      ipc.handle('llm:save-spend-budget', async (_event, request) => {
        if (request?.config?.anchor?.source === 'ai_studio_browser') {
          const current = await readBudget({ groupId: request.groupId });
          const saved = current.config?.anchor;
          const submitted = request.config.anchor;
          if (!saved || ['source', 'amountUsd', 'monthlyLimitUsd', 'projectLabel', 'periodKey', 'capturedAtUtc']
            .some(key => saved[key] !== submitted[key])
            || current.config.sharedProjectKey !== request.config.sharedProjectKey
            || current.config.resetTimezone !== request.config.resetTimezone) {
            throw new Error('billing_sync_confirmation_required');
          }
        }
        return saveBudget(request);
      });
      ipc.handle('llm:open-billing-sync', (event, { groupId } = {}) => billingSync.open(event.sender, groupId));
      ipc.handle('llm:read-billing-sync', (event, { syncId } = {}) => billingSync.read(event.sender, syncId));
      ipc.handle('llm:confirm-billing-sync', (event, request) => billingSync.confirm(event.sender, request));
      ipc.handle('llm:close-billing-sync', (event, { syncId } = {}) => billingSync.close(event.sender, syncId));
      ipc.handle('llm:clear-billing-sync-session', () => billingSync.clear());
      return () => billingSync.dispose();
  })];
}
