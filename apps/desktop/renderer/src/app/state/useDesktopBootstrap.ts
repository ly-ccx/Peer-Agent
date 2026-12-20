import type {
  CapabilityManifest,
  ClientSessionState,
  LlmProviderConfigView,
  LocaleCode,
  WorkspaceProject,
} from '@peer-agent/protocol';
import { useCallback } from 'react';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { clientApi } from '../../clientApi';

/** 限制资源会话监控的会话来源列表。 */
export const CONVERSATION_LIST_PAGE_SIZE = 40;

export interface DesktopBootstrapState {
  readonly availableLocales: readonly LocaleCode[];
  readonly capabilities: readonly CapabilityManifest[];
  readonly initError: string | null;
  readonly loading: boolean;
  readonly projects: readonly WorkspaceProject[];
  /** Authoritative provider list from the same bootstrap the window starts from.
   * The composer must not depend on a single best-effort llm:list IPC succeeding. */
  readonly llmProviders: readonly LlmProviderConfigView[];
  readonly refreshBootstrap: () => Promise<void>;
  readonly session: ClientSessionState | null;
}

const EMPTY = { locales: [] as readonly LocaleCode[], capabilities: [] as readonly CapabilityManifest[], projects: [] as readonly WorkspaceProject[], providers: [] as readonly LlmProviderConfigView[] };

/** Bootstrap readiness owns the gate for the Bot shell. */
export function useDesktopBootstrap(): DesktopBootstrapState {
  const resource = useResourceRead('desktop-bootstrap', () => clientApi.getBootstrap());
  const bootstrap = resource.value;
  const refreshBootstrap = useCallback(async () => { await resource.reload(); }, [resource.reload]);
  return {
    availableLocales: bootstrap?.availableLocales ?? EMPTY.locales,
    capabilities: bootstrap?.capabilities ?? EMPTY.capabilities,
    projects: bootstrap?.projects ?? EMPTY.projects,
    llmProviders: bootstrap?.llmProviders ?? EMPTY.providers,
    session: bootstrap?.session ?? null,
    initError: resource.error ? 'Local client bootstrap was not confirmed.' : null,
    loading: resource.loading,
    refreshBootstrap,
  };
}
