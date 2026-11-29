import { createAccountUsageAdapters } from '@peer-agent/runtime-node';
import { fetchProviderSubscriptionQuota, supportsSubscriptionQuota } from './subscription-quota.mjs';
import { resolveProviderCredential } from './provider-credential-resolver.mjs';
import { createUsageRequestLog } from './usage-request-log.mjs';
import { createAccountUsageService } from './account-usage-service.mjs';

const adapters = createAccountUsageAdapters();
const log = createUsageRequestLog();

const fetchAccountUsage = createAccountUsageService({
  adapters,
  resolveCredential: resolveProviderCredential,
  fetchLegacyQuota: fetchProviderSubscriptionQuota,
  supportsLegacyQuota: supportsSubscriptionQuota,
  readLocalRows: () => log.readAll(),
});

export async function fetchProviderAccountUsage({ readBudget, ...options }) {
  const provider = options.llmConfigStore.listProviders().find(item => item.id === options.providerId);
  const budget = provider?.spendBudget && readBudget
    ? Promise.resolve().then(() => readBudget({ groupId: provider.groupId || provider.id })).catch(() => null)
    : null;
  const [account, local] = await Promise.all([fetchAccountUsage(options), budget]);
  return local?.localBudget && account.status !== 'account_changed'
    && account.accountUsageRevision === provider.accountUsageRevision
    ? { ...account, localBudget: local.localBudget }
    : account;
}
