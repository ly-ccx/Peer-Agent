import type { LlmProviderConfigView, UnifiedUsageSnapshot, UsageDailyBucket, UsageDailySourceBucket, UsageCurrencyTotals } from '@peer-agent/protocol';

export const activitySources = ['peer', 'codex', 'claude_code', 'antigravity'] as const;
export type ActivitySource = typeof activitySources[number];
export type UsageScope = 'overview' | ActivitySource | 'vendor';
export type UsagePeriod = '30d' | '7d' | 'daily';
export type QuotaTone = 'ok' | 'warn' | 'danger' | 'muted';

export type ChannelUsage = {
  readonly groupId: string;
  readonly provider: LlmProviderConfigView;
  readonly snapshot: UnifiedUsageSnapshot;
};

export type QuotaItem = {
  readonly id: string;
  readonly groupId: string;
  readonly scope: Exclude<UsageScope, 'overview'>;
  readonly channel: string;
  readonly kind: 'window' | 'budget' | 'balance' | 'spend';
  readonly name?: string;
  readonly remaining?: number;
  readonly reset?: string;
  readonly fast?: boolean;
  readonly amount?: number;
  readonly limit?: number;
  readonly currency?: string;
  readonly metadata?: string;
  readonly observedAt?: string | number;
  readonly stale?: boolean;
  readonly partial?: boolean;
  readonly unavailable?: boolean;
};

export function quotaTone(remaining: number | undefined): QuotaTone {
  if (remaining === undefined) return 'muted';
  if (remaining < 20) return 'danger';
  return remaining < 50 ? 'warn' : 'ok';
}

function asFields(value: unknown): Readonly<Record<string, unknown>> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Readonly<Record<string, unknown>> : {};
}

function numeric(value: unknown): number | undefined {
  const number = typeof value === 'string' && value.trim() ? Number(value) : value;
  return typeof number === 'number' && Number.isFinite(number) ? number : undefined;
}

function percent(value: unknown): number | undefined {
  const number = numeric(value);
  return number === undefined ? undefined : Math.max(0, Math.min(100, number));
}

function string(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value : undefined;
}

function subscriptionScope(provider: LlmProviderConfigView, fields: Readonly<Record<string, unknown>>): 'codex' | 'claude_code' | 'antigravity' | 'vendor' {
  if (fields.runtimeKind === 'claude_code' || provider.channelId === 'claude-code') return 'claude_code';
  if (fields.runtimeKind === 'codex' || provider.authMethod === 'oauth_chatgpt' || provider.channelId === 'codex') return 'codex';
  if (fields.runtimeKind === 'antigravity' || provider.channelId === 'antigravity' || provider.channelId === 'antigravity-acp') return 'antigravity';
  return 'vendor';
}

export function quotaItems(channels: readonly ChannelUsage[], now = Date.now()): QuotaItem[] {
  const result: QuotaItem[] = [];
  for (const { groupId, provider, snapshot } of channels) {
    const { l3, l4 } = snapshot;
    const channel = provider.name;
    const appendWindows = (windows: NonNullable<typeof l3.windows>, observedAt: typeof l3.observedAt, stale: boolean) => {
      for (const [index, item] of windows.entries()) {
        const nested = item.window;
        const window = nested !== null && typeof nested === 'object' && !Array.isArray(nested) ? asFields(nested) : item;
        const name = string(window.window) ?? string(window.id);
        // This window's own reset only. A sibling window's reset must not be copied here.
        const resetValue = window.resetsAt ?? window.reset;
        const reset = string(resetValue) ?? (typeof resetValue === 'number' ? String(resetValue) : undefined);
        const resetAt = timestamp(reset);
        const remaining = resetAt <= now ? undefined : percent(window.remainingPercent);
        const prediction = asFields(item.burnRate);
        const sampleEnd = timestamp(numeric(prediction.sampleEnd) ?? string(prediction.sampleEnd));
        const limitAt = timestamp(numeric(prediction.estimatedLimitAt) ?? string(prediction.estimatedLimitAt));
        const fast = prediction.kind === 'prediction' && sampleEnd <= now && now - sampleEnd <= 20 * 60_000
          && limitAt < resetAt && resetAt > now;
        const remainingUnits = numeric(window.remaining);
        const unit = string(window.unit);
        result.push({
          id: JSON.stringify([groupId, 'window', name, index]), groupId,
          scope: subscriptionScope(provider, window), channel, kind: 'window', name, remaining, reset, observedAt, stale, fast: fast && !stale,
          metadata: remainingUnits === undefined || !unit ? undefined : `${remainingUnits.toLocaleString()} ${unit}`,
        });
      }
    };
    if (l3.status === 'observed') {
      appendWindows(l3.windows ?? [], l3.observedAt, l3.freshness === 'stale');
      if (l3.vendor) appendWindows(l3.vendor.windows, l3.vendor.observedAt, l3.freshness === 'stale');
    }
    const budget = l4.budget?.localBudget;
    const budgetUnavailable = provider.spendBudget?.enabled === true && !l4.budget;
    if (budget || budgetUnavailable) {
      const amount = numeric(budget?.estimatedSpendUsd);
      const limit = numeric(budget?.effectiveLimitUsd);
      const remaining = limit !== undefined && limit > 0 && budget?.percentUsed != null
        ? percent(100 - budget.percentUsed) : undefined;
      result.push({
        id: JSON.stringify([groupId, 'budget']), groupId, scope: 'peer', channel, kind: 'budget',
        currency: 'USD', amount, limit, remaining,
        reset: budget?.nextResetAtUtc, partial: Boolean(budget && budget.coverage !== 'complete'),
        unavailable: budgetUnavailable,
      });
    }
    if (l4.vendor?.status === 'observed') {
      for (const [index, balance] of (l4.vendor.balances ?? []).entries()) {
        const amount = numeric(balance.total);
        if (amount !== undefined) result.push({
          id: JSON.stringify([groupId, 'balance', index]), groupId, scope: 'vendor', channel, kind: 'balance', amount,
          observedAt: l4.vendor.observedAt, stale: l4.vendor.freshness === 'stale',
          currency: balance.currency ?? undefined,
        });
      }
      for (const [index, spend] of (l4.vendor.spend ?? []).entries()) {
        const amount = numeric(spend.amount);
        if (amount !== undefined) result.push({
          id: JSON.stringify([groupId, 'spend', index]), groupId, scope: 'vendor', channel, kind: 'spend', amount,
          observedAt: l4.vendor.observedAt, stale: l4.vendor.freshness === 'stale',
          currency: spend.currency, metadata: spend.period,
        });
      }
    }
  }
  return result;
}

export function hasQuotaAlert(snapshot: UnifiedUsageSnapshot | undefined, channels: readonly ChannelUsage[], items: readonly QuotaItem[]): boolean {
  return items.some(item => item.kind === 'window' && item.remaining !== undefined && item.remaining <= 15)
    || [snapshot, ...channels.map(channel => channel.snapshot)].some(value =>
      value?.l4.warning === 'local_budget_warning' || Boolean(value?.interruptions.length));
}

export function localLogOff(source: UsageScope, logs: readonly ActivitySource[]): source is 'codex' | 'claude_code' | 'antigravity' {
  return (source === 'codex' || source === 'claude_code' || source === 'antigravity') && !logs.includes(source);
}

export function balanceTotals(items: readonly QuotaItem[]): ReadonlyMap<string, number> {
  const totals = new Map<string, number>();
  for (const item of items) {
    if (item.kind !== 'balance' || !item.currency || item.amount === undefined) continue;
    const currency = item.currency.toUpperCase();
    totals.set(currency, (totals.get(currency) ?? 0) + item.amount);
  }
  return totals;
}

export function activeDays(daily: readonly UsageDailyBucket[] | undefined, period: UsagePeriod) {
  return daily?.slice(-(period === 'daily' ? 1 : period === '7d' ? 7 : 30)) ?? [];
}

export function needsBudgetSetup(items: readonly QuotaItem[], loading: boolean, partial: boolean): boolean {
  return !loading && !partial && !items.some(item => item.kind === 'budget' && (item.unavailable || (item.limit ?? 0) > 0));
}

export type ActivityTotals = {
  readonly tokens: number;
  readonly cacheHitRate: number | undefined;
  readonly apiActual: UsageCurrencyTotals;
  readonly subscriptionEquivalent: UsageCurrencyTotals;
  readonly sessions: number;
  readonly missingPrices: number;
  readonly observations: number;
};

export function activityTotals(days: readonly UsageDailyBucket[], source?: ActivitySource): ActivityTotals {
  let tokens = 0, sessions = 0, missingPrices = 0, observations = 0;
  let input = 0, cacheRead = 0;
  const apiActual: Record<string, number> = {};
  const subscriptionEquivalent: Record<string, number> = {};
  const add = (target: Record<string, number>, costs: UsageCurrencyTotals) => {
    for (const [currency, amount] of Object.entries(costs)) {
      if (typeof amount === 'number') target[currency] = (target[currency] ?? 0) + amount;
    }
  };
  for (const day of days) {
    const entry: UsageDailyBucket | UsageDailySourceBucket | undefined = source ? day.bySource[source] : day;
    if (!entry) continue;
    tokens += entry.totalTokens;
    sessions += entry.sessions;
    observations += entry.observations;
    missingPrices += entry.missingPrices;
    const tokenRows = source ? [day.bySource[source]] : Object.values(day.bySource);
    for (const row of tokenRows) {
      input += row?.inputTokens ?? 0;
      cacheRead += row?.cacheReadTokens ?? 0;
    }
    const legacy = entry.estimatedCostUsd == null ? {} : { USD: entry.estimatedCostUsd };
    const cli = source === 'codex' || source === 'claude_code' || source === 'antigravity';
    add(apiActual, entry.apiActualByCurrency ?? (cli ? {} : legacy));
    add(subscriptionEquivalent, entry.subscriptionEquivalentByCurrency ?? (cli ? legacy : {}));
  }
  const cacheHitRate = input + cacheRead > 0 ? 100 * cacheRead / (input + cacheRead) : undefined;
  return { tokens, cacheHitRate, apiActual, subscriptionEquivalent, sessions, missingPrices, observations };
}

export function formatTokens(amount: number, locale: string): string {
  return new Intl.NumberFormat(locale, { notation: 'compact', maximumFractionDigits: 1 }).format(amount);
}

export function currencyAmounts(totals: UsageCurrencyTotals | undefined, locale: string): string[] {
  const rank = (currency: string) => currency === 'USD' ? 0 : currency === 'CNY' ? 1 : 2;
  return Object.entries(totals ?? {}).sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
    .flatMap(([currency, amount]) => typeof amount === 'number' ? [formatMoney(amount, currency, locale)] : []);
}

export function formatCurrencyTotals(totals: UsageCurrencyTotals | undefined, locale: string): string {
  return currencyAmounts(totals, locale).join(' · ');
}

export function formatMoney(amount: number, currency: string | undefined, locale: string): string {
  if (!currency || !/^[A-Z]{3}$/i.test(currency)) {
    return new Intl.NumberFormat(locale, { minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(amount);
  }
  return new Intl.NumberFormat(locale, { style: 'currency', currency, currencyDisplay: 'narrowSymbol' }).format(amount);
}

export function timestamp(value: string | number | undefined): number {
  if (typeof value === 'number') return value * 1000;
  if (value && /^\d+$/.test(value)) return Number(value) * 1000;
  return value ? Date.parse(value) : NaN;
}
