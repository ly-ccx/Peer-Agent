import type { LlmProviderConfigView } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import { LlmBrandIcon } from './LlmBrandIcon';
import { isOAuthMethod } from './llmSubscriptionQuota';
import { modelConnectionState } from './ModelConnectionFeedback';

export interface ConfiguredProviderGroup {
  groupId: string;
  head: LlmProviderConfigView;
  models: readonly LlmProviderConfigView[];
}

export function providerGroups(providers: readonly LlmProviderConfigView[]): ConfiguredProviderGroup[] {
  const groups = new Map<string, LlmProviderConfigView[]>();
  for (const provider of providers) {
    const id = provider.groupId ?? provider.id;
    const models = groups.get(id);
    if (models) models.push(provider);
    else groups.set(id, [provider]);
  }
  return Array.from(groups, ([groupId, models]) => ({ groupId, head: models[0]!, models }));
}

export function providerOAuthStatus(provider: LlmProviderConfigView, zh: boolean) {
  switch (provider.oauthStatus?.status) {
    case 'connected': return zh ? '已登录' : 'Signed in';
    case 'expired': return zh ? '登录已过期' : 'Session expired';
    default: return zh ? '未登录' : 'Not signed in';
  }
}

export function ProviderDirectory({ groups, selected, zh, authLabel, testResult, onSelect }: {
  groups: readonly ConfiguredProviderGroup[];
  selected: string;
  zh: boolean;
  authLabel: (provider: LlmProviderConfigView) => string;
  testResult: (model: LlmProviderConfigView) => Parameters<typeof modelConnectionState>[1];
  onSelect: (id: string) => void;
}) {
  const title = zh ? `已接入提供商（${groups.length}）` : `Connected providers (${groups.length})`;
  return (
    <section className="provider-directory" aria-label={title}>
      <h2>{title}</h2>
      {groups.map(({ groupId, head, models }) => {
        const signedOut = isOAuthMethod(head.authMethod) && head.oauthStatus?.status !== 'connected';
        const failures = models.filter(model => {
          const state = modelConnectionState(model, testResult(model));
          return state === 'unavailable' || state === 'needs_attention';
        }).length;
        const subtitle = signedOut ? providerOAuthStatus(head, zh)
          : failures ? (zh ? `${failures} 个模型连接异常` : `${failures} model connection ${failures === 1 ? 'issue' : 'issues'}`)
          : (zh ? `${authLabel(head)} · ${models.length} 个模型` : `${authLabel(head)} · ${models.length} ${models.length === 1 ? 'model' : 'models'}`);
        return (
          <button key={groupId} data-llm-group-id={groupId} type="button" className="provider-directory-row"
            aria-pressed={selected === groupId} onClick={() => onSelect(groupId)}>
            <LlmBrandIcon tile channelId={head.channelId} providerName={head.name} serviceTemplateId={head.serviceTemplateId} />
            <span className="provider-directory-copy">
              <strong>{head.name || head.provider}</strong>
              <span className="provider-directory-subtitle" title={subtitle}>
                {(signedOut || failures > 0) && <PeerIcon name="statusDot" size={9} className={signedOut ? 'provider-login-dot' : 'provider-failure-dot'} />}
                <span>{subtitle}</span>
              </span>
            </span>
          </button>
        );
      })}
    </section>
  );
}
