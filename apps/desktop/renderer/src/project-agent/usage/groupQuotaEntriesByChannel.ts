import type { LlmProviderConfigView } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  formatMoney, quotaItems, timestamp,
  type ChannelUsage, type QuotaItem,
} from './usageQuotaModel.ts';

export type QuotaHealth = 'ok' | 'warn' | 'danger' | 'muted';
export type ChannelRuntime = 'peer' | 'codex' | 'claude_code';
type LabelKey = 'fiveHours' | 'weekly' | 'monthly' | 'session' | 'dailyWindow' | 'budget' | 'balance' | 'window';

export type QuotaSubItemModel = {
  readonly id: string;
  readonly labelKey?: LabelKey;
  readonly labelText?: string;
  readonly kind: 'window' | 'budget' | 'balance';
  readonly remainingPct?: number;
  readonly amount?: number;
  readonly currency?: string;
  readonly limit?: number;
  readonly resetAt?: string;
  readonly tone: QuotaHealth;
  readonly bottleneck: boolean;
  readonly stale?: boolean;
  readonly unavailable?: boolean;
};

export type QuotaChannelSummary =
  | { readonly kind: 'limited'; readonly labelKey?: LabelKey; readonly labelText?: string; readonly resetAt?: string }
  | { readonly kind: 'tight'; readonly labelKey?: LabelKey; readonly labelText?: string; readonly percent: number }
  | { readonly kind: 'healthy'; readonly count: number; readonly subject: 'windows' | 'full-windows' | 'pools' | 'budget' }
  | { readonly kind: 'balance'; readonly amount: number; readonly currency?: string }
  | { readonly kind: 'pending' }
  | { readonly kind: 'unavailable' };

export type QuotaChannelMetric =
  | { readonly kind: 'percent'; readonly value: number; readonly label: 'effectiveAvailability' | 'remainingBudget' }
  | { readonly kind: 'money'; readonly amount: number; readonly currency?: string; readonly label: 'availableBalance' | 'remainingBudget' }
  | { readonly kind: 'pending'; readonly label: 'effectiveAvailability' | 'remainingBudget' };

export type QuotaChannelCardModel = {
  readonly id: string;
  readonly name: string;
  readonly tone: QuotaHealth;
  readonly summary: QuotaChannelSummary;
  readonly metric: QuotaChannelMetric;
  readonly subItems: readonly QuotaSubItemModel[];
  readonly preview: readonly QuotaSubItemModel[];
  readonly hiddenCount: number;
  readonly activitySource?: 'codex' | 'claude_code';
  readonly runtime: ChannelRuntime;
  readonly order: number;
  readonly stale: boolean;
};

export type QuotaChannelProjection = {
  readonly state: 'ready' | 'loading' | 'empty' | 'refresh_failed';
  readonly cards: readonly QuotaChannelCardModel[];
};

const healthRank: Record<QuotaHealth, number> = { danger: 0, warn: 1, ok: 2, muted: 3 };
const fiveHourHorizonMs = 6 * 60 * 60 * 1000;

export function quotaHealth(remaining: number | undefined): QuotaHealth {
  if (remaining === undefined) return 'muted';
  if (remaining <= 10) return 'danger';
  if (remaining <= 30) return 'warn';
  return 'ok';
}

export function formatResetCountdown(reset: string | undefined, now: number): string {
  const remaining = Math.ceil((timestamp(reset) - now) / 60_000);
  if (!Number.isFinite(remaining) || remaining <= 0) return '';
  const days = Math.floor(remaining / 1440);
  const hours = Math.floor(remaining / 60) % 24;
  const minutes = remaining % 60;
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${minutes}m`;
  return `${minutes}m`;
}

export function stripChannelPrefix(channelName: string, raw: string): string {
  const name = channelName.trim();
  let label = raw.trim();
  if (!name || !label) return label;
  const fold = (value: string) => value.replace(/\s+/g, ' ').toLowerCase();
  for (let guard = 0; guard < 3; guard += 1) {
    if (!fold(label).startsWith(fold(name))) break;
    const rest = label.slice(name.length).replace(/^[\s·•\-|/／:：]+/, '').trim();
    if (!rest || fold(rest) === fold(label)) break;
    label = rest;
  }
  return label;
}

function windowLabelKey(name: string | undefined): LabelKey | undefined {
  const value = name?.trim().toLowerCase() ?? '';
  if (['5h', '5h 窗口', '5h window', 'primary_window', 'rolling', 'fivehours'].includes(value)) return 'fiveHours';
  if (['weekly', '7d', 'week', 'secondary_window', '每周窗口', '每周', '周窗口', 'weekly window'].includes(value)) return 'weekly';
  if (['monthly', 'month', '每月窗口', '每月', 'monthly window'].includes(value)) return 'monthly';
  if (['session', '会话窗口', 'session window'].includes(value)) return 'session';
  if (['daily', '每日窗口', 'daily window'].includes(value)) return 'dailyWindow';
  return undefined;
}

function channelRuntime(provider: LlmProviderConfigView): ChannelRuntime {
  if (provider.channelId === 'claude-code') return 'claude_code';
  if (provider.authMethod === 'oauth_chatgpt' || provider.channelId === 'codex') return 'codex';
  return 'peer';
}

function subItemTone(remaining: number | undefined, fast: boolean | undefined): QuotaHealth {
  const tone = quotaHealth(remaining);
  return fast && tone === 'ok' ? 'warn' : tone;
}

function labelOf(channelName: string, raw: string | undefined, kind: QuotaSubItemModel['kind']): Pick<QuotaSubItemModel, 'labelKey' | 'labelText'> {
  const stripped = stripChannelPrefix(channelName, raw ?? '');
  const key = windowLabelKey(stripped) ?? windowLabelKey(raw);
  if (key) return { labelKey: key };
  if (!stripped || stripped.toLowerCase() === channelName.trim().toLowerCase()) {
    if (kind === 'balance') return { labelKey: 'balance' };
    if (kind === 'budget') return { labelKey: 'budget' };
    return { labelKey: 'window' };
  }
  return { labelText: stripped };
}

function isTimeWindow(item: QuotaSubItemModel): boolean {
  return item.kind === 'window' && (item.labelKey === 'fiveHours' || item.labelKey === 'weekly'
    || item.labelKey === 'monthly' || item.labelKey === 'session' || item.labelKey === 'dailyWindow');
}

/** A 5h window must not display a reset that belongs to a longer sibling window. */
function releaseCrossMappedReset(items: QuotaSubItemModel[], now: number): QuotaSubItemModel[] {
  const longer = new Set(items.filter(item => item.labelKey === 'weekly' || item.labelKey === 'monthly')
    .map(item => item.resetAt).filter((reset): reset is string => Boolean(reset)));
  return items.map(item => {
    if (item.labelKey !== 'fiveHours' || !item.resetAt || !longer.has(item.resetAt)) return item;
    const horizon = timestamp(item.resetAt) - now;
    if (!Number.isFinite(horizon) || horizon <= fiveHourHorizonMs) return item;
    return { ...item, resetAt: undefined };
  });
}

function tighter(left: QuotaSubItemModel, right: QuotaSubItemModel): boolean {
  const leftPct = left.remainingPct ?? Number.POSITIVE_INFINITY;
  const rightPct = right.remainingPct ?? Number.POSITIVE_INFINITY;
  if (leftPct !== rightPct) return leftPct < rightPct;
  const leftReset = timestamp(left.resetAt);
  const rightReset = timestamp(right.resetAt);
  const leftOk = Number.isFinite(leftReset);
  const rightOk = Number.isFinite(rightReset);
  if (leftOk && rightOk && leftReset !== rightReset) return leftReset < rightReset;
  if (leftOk !== rightOk) return leftOk;
  return false;
}

function collapse(items: readonly QuotaSubItemModel[]): { preview: QuotaSubItemModel[]; hiddenCount: number } {
  if (items.length <= 4) return { preview: [...items], hiddenCount: 0 };
  const bottleneck = items.find(item => item.bottleneck) ?? items[0];
  const ordered = bottleneck ? [bottleneck, ...items.filter(item => item.id !== bottleneck.id)] : [...items];
  const preview = ordered.slice(0, 3);
  return { preview, hiddenCount: items.length - preview.length };
}

function currencyRank(currency: string | undefined): number {
  if (currency === 'CNY') return 0;
  if (currency === 'USD') return 1;
  return 2;
}

function buildCard(groupId: string, name: string, provider: LlmProviderConfigView, items: readonly QuotaItem[], order: number, now: number): QuotaChannelCardModel | undefined {
  const windows = items.filter(item => item.kind === 'window');
  const budgets = items.filter(item => item.kind === 'budget');
  const balances = items.filter(item => item.kind === 'balance' && item.amount !== undefined);
  if (!windows.length && !budgets.length && !balances.length) return undefined;
  const runtime = channelRuntime(provider);
  const subItems = releaseCrossMappedReset([
    ...windows.map(item => ({
      id: item.id, ...labelOf(name, item.name, 'window'), kind: 'window' as const,
      remainingPct: item.remaining, resetAt: item.reset, tone: subItemTone(item.remaining, item.fast),
      bottleneck: false, stale: item.stale,
    })),
    ...budgets.map(item => ({
      id: item.id, ...labelOf(name, undefined, 'budget'), kind: 'budget' as const,
      remainingPct: item.remaining, amount: item.amount, currency: item.currency, limit: item.limit,
      tone: item.unavailable ? 'muted' as const : subItemTone(item.remaining, false),
      bottleneck: false, unavailable: item.unavailable, stale: item.stale,
    })),
    ...[...balances].sort((left, right) => currencyRank(left.currency) - currencyRank(right.currency)
      || (right.amount ?? 0) - (left.amount ?? 0) || left.id.localeCompare(right.id)).map(item => ({
      id: item.id, ...labelOf(name, undefined, 'balance'), kind: 'balance' as const,
      amount: item.amount, currency: item.currency, tone: (item.amount ?? 0) <= 0 ? 'danger' as const : 'ok' as const,
      bottleneck: false, stale: item.stale,
    })),
  ], now);
  const activeWindows = subItems.filter(item => item.kind === 'window' && item.remainingPct !== undefined);
  let bottleneckId: string | undefined;
  for (const item of activeWindows) {
    if (!bottleneckId || tighter(item, subItems.find(candidate => candidate.id === bottleneckId)!)) bottleneckId = item.id;
  }
  const marked = subItems.map(item => ({ ...item, bottleneck: item.id === bottleneckId }));
  const bottleneck = marked.find(item => item.bottleneck);
  const { preview, hiddenCount } = collapse(marked);
  const stale = items.some(item => item.stale);
  const activitySource = runtime === 'peer' ? undefined : runtime;
  if (activeWindows.length) {
    const effective = Math.min(...activeWindows.map(item => item.remainingPct!));
    const tone = quotaHealth(effective);
    const labelKey = bottleneck?.labelKey;
    const labelText = bottleneck?.labelText;
    const full = activeWindows.every(item => item.remainingPct === 100);
    const pools = activeWindows.some(item => !isTimeWindow(item));
    const summary: QuotaChannelSummary = tone === 'danger'
      ? { kind: 'limited', labelKey, labelText, resetAt: bottleneck?.resetAt }
      : tone === 'warn'
        ? { kind: 'tight', labelKey, labelText, percent: effective }
        : { kind: 'healthy', count: activeWindows.length, subject: pools ? 'pools' : full ? 'full-windows' : 'windows' };
    return {
      id: groupId, name, tone, summary, stale, order, runtime, activitySource,
      metric: { kind: 'percent', value: effective, label: 'effectiveAvailability' },
      subItems: marked, preview, hiddenCount,
    };
  }
  const primary = marked.find(item => item.kind === 'balance');
  if (primary && primary.amount !== undefined) {
    const tightBudget = marked.filter(item => item.kind === 'budget' && item.remainingPct !== undefined)
      .sort((left, right) => (left.remainingPct ?? 101) - (right.remainingPct ?? 101))[0];
    const budgetTone = tightBudget?.tone ?? 'ok';
    const tone: QuotaHealth = primary.amount <= 0 ? 'danger' : budgetTone === 'muted' ? 'ok' : budgetTone;
    const summary: QuotaChannelSummary = primary.amount <= 0
      ? { kind: 'limited', labelKey: 'balance' }
      : tightBudget && budgetTone === 'danger'
        ? { kind: 'limited', labelKey: 'budget' }
        : tightBudget && budgetTone === 'warn'
          ? { kind: 'tight', labelKey: 'budget', percent: tightBudget.remainingPct! }
          : { kind: 'balance', amount: primary.amount, currency: primary.currency };
    return {
      id: groupId, name, tone, summary, stale, order, runtime, activitySource,
      metric: { kind: 'money', amount: primary.amount, currency: primary.currency, label: 'availableBalance' },
      subItems: marked, preview, hiddenCount,
    };
  }
  const budget = marked.find(item => item.kind === 'budget');
  if (!budget) return undefined;
  if (budget.unavailable || budget.remainingPct === undefined) {
    return {
      id: groupId, name, tone: 'muted', stale, order, runtime, activitySource,
      summary: { kind: 'pending' },
      metric: { kind: 'pending', label: 'remainingBudget' },
      subItems: marked, preview, hiddenCount,
    };
  }
  const tone = quotaHealth(budget.remainingPct);
  const remainingMoney = budget.limit != null && budget.amount != null ? budget.limit - budget.amount : undefined;
  const summary: QuotaChannelSummary = tone === 'danger'
    ? { kind: 'limited', labelKey: 'budget', resetAt: undefined }
    : tone === 'warn'
      ? { kind: 'tight', labelKey: 'budget', percent: budget.remainingPct }
      : { kind: 'healthy', count: 1, subject: 'budget' };
  return {
    id: groupId, name, tone, summary, stale, order, runtime, activitySource,
    metric: remainingMoney != null
      ? { kind: 'money', amount: remainingMoney, currency: budget.currency, label: 'remainingBudget' }
      : { kind: 'percent', value: budget.remainingPct, label: 'remainingBudget' },
    subItems: marked, preview, hiddenCount,
  };
}

export function groupQuotaEntriesByChannel(channels: readonly ChannelUsage[], options: {
  readonly now?: number;
  readonly loading?: boolean;
  readonly refreshFailed?: boolean;
} = {}): QuotaChannelProjection {
  const now = options.now ?? Date.now();
  const grouped = new Map<string, { name: string; provider: LlmProviderConfigView; items: QuotaItem[]; order: number }>();
  for (const [order, channel] of channels.entries()) {
    const current = grouped.get(channel.groupId) ?? {
      name: channel.provider.name, provider: channel.provider, items: [], order,
    };
    current.items.push(...quotaItems([channel], now));
    grouped.set(channel.groupId, current);
  }
  const cards = [...grouped.entries()].flatMap(([groupId, group]) => {
    const card = buildCard(groupId, group.name, group.provider, group.items, group.order, now);
    return card ? [card] : [];
  }).sort((left, right) => {
    const tone = healthRank[left.tone] - healthRank[right.tone];
    if (tone) return tone;
    const leftPct = left.metric.kind === 'percent' ? left.metric.value : 101;
    const rightPct = right.metric.kind === 'percent' ? right.metric.value : 101;
    if (leftPct !== rightPct) return leftPct - rightPct;
    if (left.order !== right.order) return left.order - right.order;
    return left.name.localeCompare(right.name, 'zh');
  });
  if (!cards.length) {
    return { state: options.loading ? 'loading' : options.refreshFailed ? 'refresh_failed' : 'empty', cards };
  }
  return { state: options.refreshFailed ? 'refresh_failed' : 'ready', cards };
}

type Presenter = I18nRuntime['t'];

function piece(item: { labelKey?: LabelKey; labelText?: string }, t: Presenter): string {
  if (item.labelText) return item.labelText;
  if (item.labelKey === 'fiveHours') return t('projectAgent.usageQuota.fiveHours');
  if (item.labelKey === 'weekly') return t('projectAgent.usageQuota.weekly');
  if (item.labelKey === 'monthly') return t('projectAgent.usageQuota.monthly');
  if (item.labelKey === 'session') return t('projectAgent.usageQuota.session');
  if (item.labelKey === 'dailyWindow') return t('projectAgent.usageQuota.dailyWindow');
  if (item.labelKey === 'budget') return t('projectAgent.usageQuota.budget');
  if (item.labelKey === 'balance') return t('projectAgent.usageQuota.balanceMark');
  return t('projectAgent.usageQuota.window');
}

export type PresentedQuotaRow = {
  readonly id: string;
  readonly label: string;
  readonly valueText: string;
  readonly resetText: string;
  readonly tone: QuotaHealth;
  readonly bottleneck: boolean;
  readonly percent?: number;
};

export function presentQuotaChannel(card: QuotaChannelCardModel, t: Presenter, locale: string, now: number, expanded = false): {
  readonly summary: string;
  readonly metricText: string;
  readonly metricLabel: string;
  readonly rows: readonly PresentedQuotaRow[];
  readonly hiddenCount: number;
} {
  const label = (item: { labelKey?: LabelKey; labelText?: string }) => piece(item, t);
  const summary = (() => {
    const current = card.summary;
    if (current.kind === 'limited') {
      const name = label(current);
      const reset = formatResetCountdown(current.resetAt, now);
      return reset
        ? t('projectAgent.usageQuota.summaryLimited', { label: name, reset })
        : t('projectAgent.usageQuota.summaryExhausted', { label: name });
    }
    if (current.kind === 'tight') return t('projectAgent.usageQuota.summaryTight', { label: label(current), percent: Math.round(current.percent) });
    if (current.kind === 'healthy' && current.subject === 'full-windows') return t('projectAgent.usageQuota.summaryFullWindows', { count: current.count });
    if (current.kind === 'healthy' && current.subject === 'pools') return t('projectAgent.usageQuota.summaryHealthyPools', { count: current.count });
    if (current.kind === 'healthy' && current.subject === 'budget') return t('projectAgent.usageQuota.summaryBudgetHealthy');
    if (current.kind === 'healthy') return t('projectAgent.usageQuota.summaryHealthyWindows', { count: current.count });
    if (current.kind === 'balance') return t('projectAgent.usageQuota.summaryBalance', { amount: formatMoney(current.amount, current.currency, locale) });
    if (current.kind === 'pending') return t('projectAgent.usageQuota.loadingQuotas');
    return t('projectAgent.usageQuota.emptyQuotas');
  })();
  const metricText = card.metric.kind === 'percent'
    ? `${Math.round(card.metric.value)}%`
    : card.metric.kind === 'money'
      ? formatMoney(card.metric.amount, card.metric.currency, locale)
      : '—';
  const metricLabel = t(card.metric.label === 'availableBalance'
    ? 'projectAgent.usageQuota.availableBalance'
    : card.metric.label === 'remainingBudget'
      ? 'projectAgent.usageQuota.remainingBudget'
      : 'projectAgent.usageQuota.effectiveAvailability');
  const source = expanded ? card.subItems : card.preview;
  const rows = source.map(item => {
    const money = item.amount !== undefined ? formatMoney(item.amount, item.currency, locale) : undefined;
    const valueText = item.kind === 'budget' && item.limit != null && item.amount != null && item.remainingPct !== undefined
      ? t('projectAgent.usageQuota.budgetRemaining', {
        amount: formatMoney(item.limit - item.amount, item.currency, locale),
        limit: formatMoney(item.limit, item.currency, locale),
      })
      : item.kind === 'balance'
        ? money ?? '—'
        : item.remainingPct === undefined ? '—' : `${Math.round(item.remainingPct)}%`;
    const resetText = item.kind === 'window'
      ? formatResetCountdown(item.resetAt, now)
      : item.kind === 'balance'
        ? t('projectAgent.usageQuota.balanceMark')
        : t('projectAgent.usageQuota.budgetMark');
    return {
      id: item.id, label: label(item), valueText, resetText, tone: item.tone, bottleneck: item.bottleneck,
      percent: item.remainingPct,
    };
  });
  return { summary, metricText, metricLabel, rows, hiddenCount: expanded ? 0 : card.hiddenCount };
}
