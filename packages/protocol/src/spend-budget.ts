export type ChannelSpendAnchorSource = 'ai_studio_browser' | 'manual';

export interface ChannelSpendAnchor {
  readonly periodKey: string;
  readonly amountUsd: string;
  readonly monthlyLimitUsd?: string;
  readonly capturedAtUtc: string;
  readonly source: ChannelSpendAnchorSource;
  readonly projectLabel?: string;
}

export interface ChannelSpendBudgetConfig {
  readonly enabled?: boolean;
  readonly monthlyLimitUsd?: string;
  readonly resetTimezone?: string;
  readonly warnThresholds?: readonly [number, number];
  readonly policy?: 'warn_only';
  readonly sharedProjectKey?: string;
  readonly anchor?: ChannelSpendAnchor;
}

export interface ChannelLocalBudgetSnapshot {
  readonly groupId: string;
  readonly periodKey: string;
  readonly resetTimezone: string;
  readonly windowStartUtc: string;
  readonly windowEndUtc: string;
  readonly nextResetAtUtc: string;
  readonly effectiveLimitUsd: string | null;
  readonly limitSource: 'configured' | 'anchor' | 'none';
  readonly estimatedSpendUsd: string | null;
  readonly localDeltaSpendUsd: string | null;
  readonly anchor: ChannelSpendAnchor | null;
  readonly anchorActive: boolean;
  readonly anchorExpired: boolean;
  readonly sourceKind: 'local_estimate' | 'anchor_plus_local' | 'manual_anchor_plus_local';
  readonly scopeLabel: 'channel_group' | 'shared_project';
  readonly coverage: 'complete' | 'partial' | 'none';
  readonly unpricedRequestCount: number;
  readonly truncated: boolean;
  readonly percentUsed: number | null;
  readonly alertLevel: 'normal' | 'warning' | 'critical' | 'exceeded';
  readonly pricingNote: string | null;
}

export interface ChannelBudgetView {
  readonly revision: string;
  readonly config: ChannelSpendBudgetConfig | null;
  readonly periodKey: string;
  readonly localBudget: ChannelLocalBudgetSnapshot | null;
}

export interface ChannelBudgetUpdate {
  readonly groupId: string;
  readonly revision: string;
  readonly config: ChannelSpendBudgetConfig;
}

export type BillingSyncResult<T = object> = ({ readonly ok: true } & T) | {
  readonly ok: false;
  readonly reason: string;
};

export interface BillingSyncPreview {
  readonly previewId: string;
  readonly anchor: ChannelSpendAnchor;
}

export interface BillingSyncConfirm {
  readonly syncId: string;
  readonly previewId: string;
  readonly amountUsd: string;
  readonly monthlyLimitUsd?: string;
  readonly projectLabel?: string;
}
