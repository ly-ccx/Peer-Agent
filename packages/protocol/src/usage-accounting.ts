/**
 * Usage scopes are deliberately explicit because the same token fields have
 * different meanings at each runtime boundary.
 */
import type { SessionExecutionIdentity } from './session-control.ts';

export type UsageScope =
  | 'provider_request'
  | 'runtime_turn'
  | 'conversation_lifetime';

/**
 * OTel GenAI mapping: inputTokens + cacheReadTokens + cacheWriteTokens → gen_ai.usage.input_tokens;
 * outputTokens → gen_ai.usage.output_tokens; cacheReadTokens → gen_ai.usage.cache_read.input_tokens;
 * cacheWriteTokens → gen_ai.usage.cache_creation.input_tokens.
 * Peer stores the three input buckets disjointly, while OTel input includes cache tokens.
 */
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

/** Model identity normalized by Core for catalog lookup. */
export interface CanonicalModelKey {
  readonly provider: string | null;
  readonly model: string;
}

export type UsageCostBasis = 'api_actual' | 'subscription_equivalent';
export type UsagePricingSource = 'provider_actual' | 'manual' | 'provider' | 'official_tiered'
  | 'gemini-official-reference' | 'models.dev-reference';
export type UsageCurrencyTotals = Readonly<Partial<Record<string, number>>>;

export interface UsageCostTotals {
  readonly costByCurrency?: UsageCurrencyTotals;
  readonly apiActualByCurrency?: UsageCurrencyTotals;
  readonly subscriptionEquivalentByCurrency?: UsageCurrencyTotals;
}

/**
 * model and modelVersion map to gen_ai.request.model and gen_ai.response.model.
 * Peer extensions: peer.usage.currency, peer.usage.cost_basis, peer.usage.pricing_source,
 * and peer.usage.catalog_version. Older ledger entries use estimatedCostUsd alone.
 */
export interface RequestSpend {
  readonly id: string;
  readonly at: string;
  readonly groupId: string;
  readonly model: string;
  readonly modelVersion?: string;
  readonly rawPromptTokens?: number;
  readonly usage: UsageAmounts | null;
  readonly estimatedCostUsd: string | null;
  readonly pricingSource?: UsagePricingSource;
  readonly currency?: string;
  readonly estimatedCost?: string | number | null;
  readonly catalogVersion?: string;
  readonly costBasis?: UsageCostBasis;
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

export interface UnifiedUsageQuery {
  readonly schemaVersion?: 1;
  readonly filters?: {
    readonly runtimeKind?: import('./project.ts').RuntimeKind | 'antigravity';
    readonly botId?: string;
    readonly matterId?: string;
    readonly workspaceId?: string;
    readonly groupId?: string;
    readonly accountScope?: string;
    readonly accountUsageRevision?: string;
    readonly from?: string;
    readonly until?: string;
    readonly offset?: number;
    readonly limit?: number;
  };
  readonly localLogs?: readonly ('codex' | 'claude_code' | 'antigravity')[];
  readonly window?: '5h' | 'daily' | 'weekly' | 'monthly' | '7d' | '30d';
  readonly includeDaily?: boolean;
  readonly includeActivity?: boolean;
  readonly activityInterval?: UsageActivity['interval'];
  readonly timezone?: string;
  /** Defaults to true for v1 callers. Disabling it skips L1/L2 and their summaries. */
  readonly includeLocalLedger?: boolean;
  readonly forceRefresh?: boolean;
  readonly refreshSubscription?: boolean;
  readonly refreshVendor?: boolean;
  /** Read-only local execution-engine subscription cards. */
  readonly refreshRuntime?: boolean;
}

export interface UsageObservationPage {
  readonly source?: 'peer' | 'codex' | 'claude_code' | 'antigravity';
  readonly status: 'observed' | 'partial' | 'unavailable';
  readonly freshness: 'current' | 'unavailable';
  readonly missingReason?: string;
  readonly observedAt?: string;
  readonly unit?: 'tokens';
  readonly coverage?: { files: number; scannedBytes: number; damagedLines: number; oversizedNonUsageLines?: number; gaps: number; partial: boolean };
  readonly page?: {
    readonly rows: readonly UsageObservationRow[];
    readonly totals: UsageObservationTotals;
    readonly nextOffset: number | null;
  };
}
export interface UsageObservationRow extends Readonly<Record<string, unknown>> {
  readonly at: string;
  readonly model?: string | null;
  readonly currency?: string | null;
  readonly estimatedCost?: string | number | null;
  readonly estimatedCostUsd?: number | null;
  readonly costBasis?: UsageCostBasis | null;
  readonly pricingSource?: UsagePricingSource | 'mixed' | null;
  readonly catalogVersion?: string | null;
}

export interface UsageObservationTotals extends UsageCostTotals {
  readonly inputTokens?: number | null;
  readonly outputTokens?: number | null;
  readonly cacheReadTokens?: number | null;
  readonly cacheWriteTokens?: number | null;
  readonly observations?: number | null;
  readonly turns?: number | null;
  readonly providerRequestCount?: number | null;
  readonly unknownRequestCounts?: number | null;
  readonly detailCount?: number | null;
  readonly missingPrices?: number | null;
  readonly from?: string | null;
  readonly until?: string | null;
}
export interface UsageDailySourceBucket extends UsageAmounts, UsageCostTotals {
  readonly estimatedCostUsd: number | null;
  readonly missingPrices: number;
  readonly sessions: number;
  readonly observations: number;
}

export interface UsageDailyBucket extends UsageCostTotals {
  readonly date: string;
  readonly totalTokens: number;
  readonly estimatedCostUsd: number | null;
  readonly missingPrices: number;
  readonly sessions: number;
  readonly observations: number;
  readonly bySource: Readonly<Partial<Record<'peer' | 'codex' | 'claude_code' | 'antigravity', UsageDailySourceBucket>>>;
}

export interface UsageActivityMetrics extends UsageAmounts, UsageCostTotals {
  readonly observations: number;
  readonly sessions: number;
  readonly turns: number;
  readonly providerRequestCount: number;
  readonly unknownRequestCounts: number;
  readonly missingPrices: number;
}

export interface UsageActivityRow extends UsageActivityMetrics {
  readonly key: string | null;
  readonly groupId: string | null;
  readonly runtimeKind: string | null;
  readonly subscription: boolean;
}

export interface UsageActivityBucket extends UsageActivityMetrics {
  readonly period: string;
}

export interface UsageActivity {
  readonly totals: UsageActivityMetrics;
  readonly byModel: readonly UsageActivityRow[];
  readonly byBot: readonly UsageActivityRow[];
  readonly byRuntime: readonly UsageActivityRow[];
  readonly byRole: readonly UsageActivityRow[];
  readonly byChannel: readonly UsageActivityRow[];
  readonly interval: 'hour' | 'day';
  readonly trend: readonly UsageActivityBucket[];
  readonly unverifiedLocal: Readonly<Partial<Record<'codex' | 'claude_code' | 'antigravity', UsageActivityMetrics>>>;
}

export type UsageQuotaKind =
  | 'rolling_5h'
  | 'daily'
  | 'weekly'
  | 'monthly'
  | 'session'
  | 'model_pool'
  | 'mcp'
  | 'key_limit'
  | 'balance';

export interface UsageQuotaWindow {
  readonly id: string;
  readonly window?: string;
  readonly kind?: UsageQuotaKind;
  readonly label?: string;
  readonly usedPercent?: number;
  readonly remainingPercent?: number;
  readonly resetsAt?: string;
  readonly reset?: string;
  readonly available?: boolean;
  readonly unit?: string;
  readonly used?: number;
  readonly limit?: number;
  readonly remaining?: number;
}

/** ChatGPT usage credits and banked rate-limit resets. This is not a cash balance. */
export interface UsageQuotaCredits {
  readonly hasCredits: boolean;
  readonly unlimited: boolean;
  readonly balance?: number;
  readonly approxLocalMessages?: number;
  readonly resetTokensRemaining?: number;
  readonly applicableResetTokens?: number;
  readonly nextResetTokenExpiresAt?: string;
}

export interface UsageQuotaChannel {
  readonly channelId: string;
  readonly sourceKind: 'provider' | 'runtime';
  readonly planTier?: string;
  readonly freshness: 'fresh' | 'stale' | 'unavailable';
  readonly refreshFailure?: string;
  readonly credits?: UsageQuotaCredits;
  readonly windows: readonly UsageQuotaWindow[];
  readonly balances?: readonly {
    readonly currency?: string;
    readonly total: string;
    readonly paid?: string;
    readonly granted?: string;
    readonly currencyMissing?: boolean;
  }[];
  readonly spend?: readonly { readonly currency: string; readonly period: string; readonly amount: string }[];
}

export interface UnifiedUsageSnapshot {
  readonly schemaVersion: 1;
  readonly observedAt: string;
  readonly account: { readonly accountScope: string; readonly accountUsageRevision: string } | null;
  readonly catalogVersion?: string;
  readonly refreshInProgress?: boolean;
  readonly daily?: readonly UsageDailyBucket[];
  readonly activity?: UsageActivity;
  readonly l1: UsageObservationPage;
  readonly l2: readonly { readonly source: 'codex' | 'claude_code' | 'antigravity'; readonly observation: UsageObservationPage }[];
  readonly l3: {
    readonly status: 'observed' | 'unavailable';
    readonly source?: 'official_subscription' | 'official_api';
    readonly freshness?: 'current' | 'fresh' | 'stale' | 'unavailable';
    readonly sourceKind?: 'provider' | 'runtime';
    readonly channelId?: string;
    readonly planTier?: string;
    readonly credits?: UsageQuotaCredits;
    readonly refreshFailure?: string;
    readonly missingReason?: string;
    readonly observedAt?: number | string;
    readonly windows?: readonly Readonly<Record<string, unknown>>[];
    readonly vendor?: {
      readonly observedAt?: string;
      readonly windows: readonly Readonly<Record<string, unknown>>[];
    };
  };
  readonly l4: {
    readonly status: 'observed' | 'unavailable';
    readonly source?: 'channel_spend_budget';
    readonly currency?: 'USD';
    readonly missingReason?: string;
    readonly warning?: 'local_budget_warning' | null;
    readonly budget?: import('./spend-budget.ts').ChannelBudgetView;
    readonly vendor?: { readonly status: 'observed' | 'unavailable'; readonly missingReason?: string;
      readonly freshness?: 'current' | 'fresh' | 'stale' | 'unavailable';
      readonly sourceKind?: 'provider' | 'runtime';
      readonly channelId?: string;
      readonly planTier?: string;
      readonly observedAt?: string;
      readonly refreshFailure?: string;
      readonly balances?: readonly { currency?: string | null; total: string; paid?: string; granted?: string; currencyMissing?: boolean }[];
      readonly spend?: readonly { currency: string; period: string; amount: string }[] };
  };
  readonly quotaChannels?: readonly UsageQuotaChannel[];
  readonly interruptions: readonly { readonly kind: 'quota_exhausted' | 'usage_limit_unknown' | 'rate_limited';
    readonly observedAt: string; readonly retryAfterMs: number | null; readonly runtimeIdentity: import('./project.ts').RuntimeFrozenIdentity;
    readonly conversationId: string; readonly matterId: string | null; readonly resumePolicy: 'reconcile_attempt' }[];
}
