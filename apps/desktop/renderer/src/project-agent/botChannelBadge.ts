import {
  isGlobalBotProfile,
  type LockedConversationRuntime,
  type RuntimeBinding,
  type RuntimeKind,
} from '@peer-agent/protocol';
import { executorKindFromRuntime } from './runtimeBrandCatalog.ts';

export interface BotChannelProfile {
  readonly kind?: 'project' | 'global';
  readonly runtimeBinding?: RuntimeBinding | null;
}

/** A configured runtime row, used only to recover an ACP product id from an instance id. */
export interface RuntimeBrandSource {
  readonly manifest: { readonly id: string };
  readonly instance: { readonly instanceId: string };
}

export interface BotAvatarRuntimeProps {
  readonly executorKind: string;
  readonly runtimeManifestId: string | null;
}

export interface BotAvatarRuntimeSource {
  /** Engine of the bot's live direct thread. Wins over the profile default. */
  readonly activeRuntimeBinding?: RuntimeBinding | null;
  /** Engine locked on the thread currently on screen. */
  readonly lockedRuntime?: Pick<LockedConversationRuntime, 'kind' | 'instanceId' | 'manifestId'> | null;
  /** Capsule selection, or the engine chosen for a still-empty thread. */
  readonly draftBinding?: RuntimeBinding | null;
  readonly entries?: readonly RuntimeBrandSource[] | null;
}

export type BotChannelBadgeDecision = {
  readonly kind: 'engine';
  readonly manifestId: string;
  readonly executorKind: string;
};

export function runtimeManifestIdFromBinding(binding?: RuntimeBinding | null): string | null {
  if (!binding?.kind || binding.kind === 'peer') return null;
  if (binding.kind === 'acp') return binding.acpProductId || 'custom_acp';
  return binding.kind;
}

function productIdFor(
  kind: RuntimeKind | string | null | undefined,
  productId: string | null | undefined,
  instanceId: string | null | undefined,
  entries?: readonly RuntimeBrandSource[] | null,
): string | undefined {
  if (kind !== 'acp') return productId || undefined;
  if (productId) return productId;
  return entries?.find(entry => entry.instance.instanceId === instanceId)?.manifest.id;
}

function propsForBinding(
  binding: RuntimeBinding | null | undefined,
  entries?: readonly RuntimeBrandSource[] | null,
): BotAvatarRuntimeProps | null {
  if (!binding?.kind) return null;
  const acpProductId = productIdFor(binding.kind, binding.acpProductId, binding.instanceId, entries);
  const resolved = binding.kind === 'acp' && acpProductId && acpProductId !== binding.acpProductId
    ? { ...binding, acpProductId }
    : binding;
  return {
    executorKind: executorKindFromRuntime(resolved.kind, resolved.kind === 'acp' ? acpProductId : resolved.acpProductId),
    runtimeManifestId: runtimeManifestIdFromBinding(resolved),
  };
}

function bindingFromLocked(
  locked: BotAvatarRuntimeSource['lockedRuntime'],
  entries?: readonly RuntimeBrandSource[] | null,
): RuntimeBinding | null {
  if (!locked?.kind) return null;
  const acpProductId = productIdFor(locked.kind, locked.kind === 'acp' ? locked.manifestId : undefined, locked.instanceId, entries);
  return {
    kind: locked.kind,
    instanceId: locked.instanceId,
    ...(acpProductId ? { acpProductId } : {}),
  };
}

const PEER_AVATAR: BotAvatarRuntimeProps = { executorKind: 'peer', runtimeManifestId: null };

/**
 * The cat wears the execution engine that is actually in front of the user.
 * A locked thread wins, then a draft selection, then the live thread, then the
 * bot's default. Peer Core and the global Peer bot stay unmarked.
 */
export function botAvatarRuntimeProps(
  profile: BotChannelProfile | null | undefined,
  source?: BotAvatarRuntimeSource | null,
): BotAvatarRuntimeProps {
  if (isGlobalBotProfile(profile)) return PEER_AVATAR;
  const entries = source?.entries;
  const candidates = [
    bindingFromLocked(source?.lockedRuntime, entries),
    source?.draftBinding,
    source?.activeRuntimeBinding,
    profile?.runtimeBinding,
  ];
  for (const binding of candidates) {
    const props = propsForBinding(binding, entries);
    if (props) return props;
  }
  return PEER_AVATAR;
}

/**
 * External engines wear their official mark. Peer Core stays blank:
 * model-provider logos never stand in for an execution engine.
 */
export function resolveBotChannelBadge(input: {
  readonly executorKind?: string | null;
  readonly runtimeManifestId?: string | null;
}): BotChannelBadgeDecision | null {
  const executorKind = input.executorKind || 'peer';
  const manifestId = input.runtimeManifestId || null;
  const external = executorKind !== 'peer' || Boolean(manifestId && manifestId !== 'peer');
  if (!external) return null;
  return { kind: 'engine', manifestId: manifestId || executorKind, executorKind };
}
