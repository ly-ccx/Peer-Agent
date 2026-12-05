/**
 * Usage scopes are deliberately explicit because the same token fields have
 * different meanings at each runtime boundary.
 */
import type { SessionExecutionIdentity } from './session-control.ts';

export type UsageScope =
  | 'provider_request'
  | 'runtime_turn'
  | 'conversation_lifetime';

export interface UsageAmounts {
  readonly inputTokens: number;
  readonly outputTokens: number;
  readonly totalTokens: number;
  readonly cacheReadTokens: number;
  readonly cacheWriteTokens: number;
}

/** Capacity truth for one canonical request sent to a provider. */
export interface ProviderRequestUsage extends UsageAmounts {
  readonly usageScope: 'provider_request';
  readonly requestIndex: number;
  readonly requestPurpose: 'agent' | 'compaction_summary' | 'input_prediction';
  readonly requestFingerprint?: string;
}

export interface RequestSpend {
  readonly id: string;
  readonly at: string;
  readonly groupId: string;
  readonly model: string;
  readonly modelVersion?: string;
  readonly rawPromptTokens?: number;
  readonly usage: UsageAmounts | null;
  readonly estimatedCostUsd: string | null;
  readonly pricingSource?: 'manual' | 'provider' | 'gemini-official-reference' | 'models.dev-reference';
}

/** Billable sum of every provider request executed by one user/runtime turn. */
export interface RuntimeTurnUsage extends UsageAmounts {
  readonly usageScope: 'runtime_turn';
  readonly providerRequestCount: number;
  readonly requestBreakdown?: readonly RequestSpend[];
}

/** ADR131 canonical billing snapshot. It never seeds context or proves execution. */
export interface NativeRuntimeUsageSnapshot {
  readonly schemaVersion: 1 | 2;
  readonly knownAmountsOnly: true;
  readonly workId: string;
  readonly execution: SessionExecutionIdentity;
  readonly conversationId: string;
  readonly usage: RuntimeTurnUsage;
  readonly attribution: {
    readonly id: string; readonly streamId: string; readonly at: string;
    readonly modelProviderId: string; readonly model: string; readonly groupId?: string | null;
    readonly runtimeKind?: import('./project.ts').RuntimeKind;
    readonly runtimeInstanceId?: string;
    readonly upstreamEventId?: string;
    readonly upstreamSessionId?: string;
    readonly botId?: string;
    readonly matterId?: string;
    readonly accountScope?: string;
    readonly accountUsageRevision?: string;
    readonly runId?: string;
    readonly turnId?: string;
    readonly attemptId?: string;
    readonly source?: 'peer_provider' | 'runtime_protocol';
    readonly role: 'work_session'; readonly workspaceId: string;
    readonly providerName?: string | null; readonly estimatedCostUsd?: number | null; readonly pricingSource?: string | null;
  };
}

/** One bounded native recovery batch; remaining records retain their identity. */
export interface NativeUsageRecoveryProgress {
  readonly schemaVersion: 1;
  readonly settled: number;
  readonly remaining: number;
}

/** Durable billable sum for one provider/model key inside a conversation ledger. */
export interface ConversationLifetimeModelUsage {
  /** Stable provider binding id, e.g. '5198c365-...::ultimate'. */
  readonly modelProviderId: string;
  readonly model?: string;
  readonly providerName?: string;
  readonly inputTokens: number;
  readonly outputTokens: number;
  readonly totalTokens: number;
  readonly cacheReadTokens: number;
  readonly cacheWriteTokens: number;
  readonly estimatedCostUsd: number;
  readonly requestCount: number;
}

/** Durable billable sum across completed runtime turns in one conversation. */
export interface ConversationLifetimeUsage extends UsageAmounts {
  readonly usageScope: 'conversation_lifetime';
  readonly runtimeTurnCount?: number;
  /**
   * Per-model split of the same lifetime totals. Keyed by modelProviderId.
   * Absent for conversations recorded before the byModel ledger existed
   * (statistics then fall back to the request-level snapshot, or to the
   * legacy "lifetime totals × current price" estimate).
   */
  readonly byModel?: Readonly<Record<string, ConversationLifetimeModelUsage>>;
}
