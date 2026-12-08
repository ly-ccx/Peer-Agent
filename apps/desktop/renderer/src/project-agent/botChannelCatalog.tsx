import type { LlmProviderConfigView } from '@peer-agent/protocol';
import { createContext, useContext, type ReactNode } from 'react';
import { botAvatarRuntimeProps, type BotChannelProfile, type ChannelProviderHint } from './botChannelBadge';

const BotChannelCatalogContext = createContext<readonly ChannelProviderHint[] | undefined>(undefined);

export function BotChannelProvider({
  providers,
  children,
}: {
  readonly providers?: readonly LlmProviderConfigView[];
  readonly children: ReactNode;
}) {
  return <BotChannelCatalogContext.Provider value={providers}>{children}</BotChannelCatalogContext.Provider>;
}

export function useBotProviderCatalog() {
  return useContext(BotChannelCatalogContext);
}

export function useBotAvatarRuntime(profile: BotChannelProfile | null | undefined) {
  return botAvatarRuntimeProps(profile, useBotProviderCatalog());
}
