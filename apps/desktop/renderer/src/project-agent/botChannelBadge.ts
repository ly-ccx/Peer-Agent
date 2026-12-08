import type { LlmProviderConfigView, ProjectModelPolicy, RuntimeBinding } from '@peer-agent/protocol';
import { resolveLlmBrand, type LlmBrandHints, type LlmBrandId } from '../app/components/llmBrand.ts';
import { executorKindFromRuntime, resolveRuntimeBrandId } from './runtimeBrandCatalog.ts';

/** Model channels whose official mark already lives in the ACP registry. */
const PROVIDER_VECTOR: Readonly<Partial<Record<LlmBrandId, string>>> = {
  openai: 'codex-acp',
  anthropic: 'claude-acp',
  google: 'gemini',
  xai: 'grok-build',
  kimi: 'kimi',
  moonshot: 'kimi',
  qwen: 'qwen-code',
  zhipu: 'glm-acp-agent',
  minimax: 'minimax-code',
  opencode: 'opencode',
};

/** Channels that ship as the provider's official bitmap rather than a registry SVG. */
const PROVIDER_RASTER = new Set<LlmBrandId>([
  'deepseek',
  'openrouter',
  'volcengine',
  'bailian',
  'xiaomi',
  'meta',
  'mistral',
]);

export type ChannelProviderHint = Pick<LlmProviderConfigView,
  'id' | 'provider' | 'name' | 'model' | 'baseUrl' | 'isDefault' | 'enabled' | 'apiKeyConfigured'> & {
  readonly channelId?: LlmProviderConfigView['channelId'];
  readonly serviceTemplateId?: string;
};

export interface BotChannelProfile {
  readonly runtimeBinding?: RuntimeBinding | null;
  readonly modelPolicy?: ProjectModelPolicy | null;
}

export type BotChannelBadgeDecision =
  | { readonly kind: 'engine'; readonly manifestId: string; readonly executorKind: string }
  | { readonly kind: 'raster'; readonly brand: LlmBrandId; readonly hints: LlmBrandHints };

export function runtimeManifestIdFromBinding(binding?: RuntimeBinding | null): string | null {
  if (!binding?.kind || binding.kind === 'peer') return null;
  if (binding.kind === 'acp') return binding.acpProductId || 'custom_acp';
  return binding.kind;
}

function usableProvider(provider: ChannelProviderHint) {
  return provider.enabled !== false && provider.apiKeyConfigured !== false;
}

function hintsFromProvider(provider: ChannelProviderHint): LlmBrandHints {
  return {
    brand: provider.provider,
    channelId: provider.channelId,
    providerName: provider.name,
    serviceTemplateId: provider.serviceTemplateId,
    modelId: provider.model,
    baseUrl: provider.baseUrl,
  };
}

/** Peer Core wears the active model channel. An unbound bot wears nothing. */
export function providerBrandHintsForProfile(
  profile: BotChannelProfile | null | undefined,
  providers: readonly ChannelProviderHint[] | null | undefined,
): LlmBrandHints | null {
  const binding = profile?.runtimeBinding;
  if (binding?.kind && binding.kind !== 'peer') return null;
  const fixed = profile?.modelPolicy?.overrides?.project_agent;
  const fixedId = fixed?.mode === 'fixed' ? fixed.modelProviderId : undefined;
  const list = providers ?? [];
  const match = fixedId
    ? list.find(provider => provider.id === fixedId || provider.model === fixedId)
    : undefined;
  if (match) return hintsFromProvider(match);
  if (fixedId) return { modelId: fixedId, channelId: fixedId };
  const usable = list.filter(usableProvider);
  const chosen = usable.find(provider => provider.isDefault) ?? (usable.length === 1 ? usable[0] : undefined);
  return chosen ? hintsFromProvider(chosen) : null;
}

export function botAvatarRuntimeProps(
  profile: BotChannelProfile | null | undefined,
  providers?: readonly ChannelProviderHint[] | null,
) {
  const binding = profile?.runtimeBinding;
  return {
    executorKind: executorKindFromRuntime(binding?.kind, binding?.acpProductId),
    runtimeManifestId: runtimeManifestIdFromBinding(binding),
    providerBrandHints: providerBrandHintsForProfile(profile, providers),
  };
}

function hinted(hints: LlmBrandHints | null | undefined) {
  if (!hints) return false;
  return [hints.brand, hints.channelId, hints.providerName, hints.serviceTemplateId, hints.modelId, hints.baseUrl]
    .some(value => typeof value === 'string' && value.trim().length > 0);
}

/**
 * External engines wear their registry mark. Peer Core wears the model channel,
 * and only when that channel is actually connected.
 */
export function resolveBotChannelBadge(input: {
  readonly executorKind?: string | null;
  readonly runtimeManifestId?: string | null;
  readonly providerBrandHints?: LlmBrandHints | null;
}): BotChannelBadgeDecision | null {
  const executorKind = input.executorKind || 'peer';
  const manifestId = input.runtimeManifestId || null;
  const external = executorKind !== 'peer' || Boolean(manifestId && manifestId !== 'peer');
  if (external) {
    return { kind: 'engine', manifestId: manifestId || executorKind, executorKind };
  }
  if (!hinted(input.providerBrandHints)) return null;
  const hints = input.providerBrandHints!;
  const brand = resolveLlmBrand(hints);
  if (brand === 'unknown') return null;
  const vector = PROVIDER_VECTOR[brand];
  if (vector && resolveRuntimeBrandId(vector)) return { kind: 'engine', manifestId: vector, executorKind: 'peer' };
  if (PROVIDER_RASTER.has(brand)) return { kind: 'raster', brand, hints };
  return null;
}
