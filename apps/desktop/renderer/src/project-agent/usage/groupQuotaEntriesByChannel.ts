import type { I18nRuntime } from '@peer-agent/i18n';
import type {
  LlmProviderConfigView, UnifiedUsageSnapshot, UsageQuotaChannel, UsageQuotaCredits, UsageQuotaKind, UsageQuotaWindow,
} from '@peer-agent/protocol';
import {
  formatMoney, quotaItems, timestamp,
  type ChannelUsage, type QuotaItem,
} from './usageQuotaModel.ts';

export type QuotaHealth = 'ok' | 'warn' | 'danger' | 'muted';
export type ChannelRuntime = 'peer' | 'codex' | 'claude_code' | 'antigravity';
type LabelKey = 'fiveHours' | 'weekly' | 'monthly' | 'session' | 'dailyWindow' | 'budget' | 'balance' | 'window';

export type QuotaSubItemModel = {
  readonly id: string;
  readonly labelKey?: LabelKey;
  readonly labelText?: string;
  readonly windowKind?: UsageQuotaKind;
  readonly windowId?: string;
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
  | { readonly kind: 'healthy'; readonly count: number; readonly subject: 'windows' | 'full-windows' | 'pools' | 'budget'; readonly resetAt?: string }
  | { readonly kind: 'balance'; readonly amount: number; readonly currency?: string; readonly pure?: boolean; readonly unlabeled?: boolean; readonly paid?: number; readonly granted?: number }
  | { readonly kind: 'credits'; readonly weekly: boolean; readonly unlimited: boolean; readonly balance?: number; readonly resetAt?: string; readonly labelKey?: LabelKey; readonly labelText?: string }
  | { readonly kind: 'pending' }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'offline' };

export type QuotaChannelMetric =
  | { readonly kind: 'percent'; readonly value: number; readonly label: 'effectiveAvailability' | 'remainingBudget' }
  | { readonly kind: 'money'; readonly amount: number; readonly currency?: string; readonly label: 'availableBalance' | 'remainingBudget' }
  | { readonly kind: 'pending'; readonly label: 'effectiveAvailability' | 'remainingBudget' };

export type QuotaChannelCardModel = {
  readonly id: string;
  readonly name: string;
  readonly channelId: string;
  readonly sourceKind: 'provider' | 'runtime';
  readonly planTier?: string;
  readonly freshness: 'fresh' | 'stale' | 'unavailable';
  readonly refreshFailure?: string;
  readonly credits?: UsageQuotaCredits;
  readonly balances?: UsageQuotaChannel['balances'];
  readonly tone: QuotaHealth;
  readonly summary: QuotaChannelSummary;
  readonly metric: QuotaChannelMetric;
  readonly subItems: readonly QuotaSubItemModel[];
  readonly preview: readonly QuotaSubItemModel[];
  readonly hiddenCount: number;
  readonly activitySource?: 'codex' | 'claude_code' | 'antigravity';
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
const previewLimit = 4;
const runtimeNames: Readonly<Record<string, string>> = {
  codex: 'Codex',
  'claude-code': 'Claude Code',
  cursor: 'Cursor',
  antigravity: 'Antigravity',
  'antigravity-acp': 'Antigravity',
};

const bareLabels = new Set([
  'rolling_5h', '5h', '5h window', '5h 窗口', 'primary_window', 'rolling', 'fivehours',
  'daily', 'daily window', '每日窗口', 'dailywindow',
  'weekly', '7d', 'week', 'secondary_window', 'weekly window', '每周窗口', '每周', '周窗口',
  'monthly', 'month', 'monthly window', '每月窗口', '每月', '30d',
  'session', 'session window', '会话窗口',
  'mcp', 'mcp_monthly', 'mcp_weekly', 'mcp_5h',
  'key_limit', 'key limit', 'model_pool', 'balance', 'credits', 'window', '订阅窗口',
  'glm-0', 'glm-1', 'primary', 'secondary',
]);

export function quotaHealth(remaining: number | undefined): QuotaHealth {
  if (remaining === undefined) return 'muted';
  if (remaining <= 10) return 'danger';
  if (remaining <= 30) return 'warn';
  return 'ok';
}

function resetParts(reset: string | undefined, now: number) {
  const remaining = Math.ceil((timestamp(reset) - now) / 60_000);
  if (!Number.isFinite(remaining) || remaining <= 0) return undefined;
  return {
    days: Math.floor(remaining / 1440),
    hours: Math.floor(remaining / 60) % 24,
    minutes: remaining % 60,
  };
}

function joinParts(parts: string[]): string {
  return parts.filter(Boolean).join(' ');
}

/** Full card copy includes the reset sentence. Compact row copy keeps the units short. */
export function formatResetCountdown(
  reset: string | undefined, now: number, locale = 'en', style: 'full' | 'compact' = 'compact',
): string {
  const parts = resetParts(reset, now);
  if (!parts) return '';
  const zh = locale.toLowerCase().startsWith('zh');
  if (zh) {
    const body = joinParts([
      parts.days ? `${parts.days}天` : '',
      parts.hours ? `${parts.hours}小时` : '',
      parts.minutes ? (style === 'compact' && (parts.days || parts.hours) ? `${parts.minutes}分` : `${parts.minutes}分钟`) : '',
    ]);
    return style === 'full' ? `${body}后重置` : body;
  }
  const compact = joinParts([
    parts.days ? `${parts.days}d` : '',
    parts.hours ? `${parts.hours}h` : '',
    parts.minutes ? `${parts.minutes}m` : '',
  ]);
  return style === 'full' ? `Resets in ${compact}` : compact;
}

export function stripChannelPrefix(channelName: string, raw: string): string {
  const name = channelName.trim();
  let label = raw.trim();
  if (!name || !label) return label;
  const fold = (value: string) => value.replace(/\s+/g, ' ').toLowerCase();
  for (let guard = 0; guard < 3; guard += 1) {
    if (!fold(label).startsWith(fold(name))) break;
    const after = label.slice(name.length);
    if (!/^\s*[·•\-|/／:：]/.test(after)) break;
    const rest = after.replace(/^\s*[·•\-|/／:：]+\s*/, '').trim();
    if (!rest || fold(rest) === fold(label)) break;
    label = rest;
  }
  return label;
}

export function refreshFailureText(code: string | undefined, locale: string): string {
  const zh = locale.toLowerCase().startsWith('zh');
  const value = code ?? '';
  if (/not_logged_in|signed_out|auth_required/.test(value)) return zh ? '未登录' : 'Not signed in';
  if (/oauth_refresh_pending/.test(value)) {
    return zh ? '授权刷新未完成，请重新登录' : 'Sign-in refresh did not finish; please reconnect';
  }
  if (/auth_expired|credential|expired|\b(401|403)\b/.test(value)) return zh ? '凭证已过期，请重新登录' : 'Credential expired. Sign in again';
  if (/timeout|timed out|deadline/i.test(value)) return zh ? '查询超时' : 'Query timed out';
  if (/network|unavailable|econn/i.test(value)) return zh ? '网络异常' : 'Network error';
  return zh ? '刷新失败' : 'Refresh failed';
}

function isBare(value: string | undefined): boolean {
  const folded = value?.trim().toLowerCase() ?? '';
  return !folded || bareLabels.has(folded);
}

function isCreditsWindow(window: UsageQuotaWindow): boolean {
  return /^credits$/i.test(window.id) || /^credits$/i.test(window.label ?? '') || /^credits$/i.test(window.window ?? '');
}

function windowLabelKey(name: string | undefined): LabelKey | undefined {
  const value = name?.trim().toLowerCase() ?? '';
  if (['5h', '5h 窗口', '5h window', 'primary_window', 'rolling', 'fivehours', 'rolling_5h', 'glm-0'].includes(value)) return 'fiveHours';
  if (['weekly', '7d', 'week', 'secondary_window', '每周窗口', '每周', '周窗口', 'weekly window', 'glm-1'].includes(value)) return 'weekly';
  if (['monthly', 'month', '每月窗口', '每月', 'monthly window'].includes(value)) return 'monthly';
  if (['session', '会话窗口', 'session window'].includes(value)) return 'session';
  if (['daily', '每日窗口', 'daily window'].includes(value)) return 'dailyWindow';
  return undefined;
}

function inferKind(name: string | undefined, id?: string): UsageQuotaKind | undefined {
  const key = windowLabelKey(name) ?? windowLabelKey(id);
  if (key === 'fiveHours') return 'rolling_5h';
  if (key === 'weekly') return 'weekly';
  if (key === 'monthly') return 'monthly';
  if (key === 'dailyWindow') return 'daily';
  if (key === 'session') return 'session';
  return undefined;
}

function channelRuntime(provider: LlmProviderConfigView | undefined, channelId: string): ChannelRuntime {
  if (provider?.channelId === 'claude-code' || channelId === 'claude-code') return 'claude_code';
  if (provider?.authMethod === 'oauth_chatgpt' || provider?.channelId === 'codex' || channelId === 'codex' || channelId === 'openai') return 'codex';
  if (provider?.channelId === 'antigravity' || provider?.channelId === 'antigravity-acp' || channelId === 'antigravity' || channelId === 'antigravity-acp') return 'antigravity';
  return 'peer';
}

function runtimeDisplayName(channelId: string, providerName?: string): string {
  if (providerName?.trim()) return providerName.trim();
  return runtimeNames[channelId] ?? channelId;
}

function subItemTone(remaining: number | undefined, fast: boolean | undefined): QuotaHealth {
  const tone = quotaHealth(remaining);
  return fast && tone === 'ok' ? 'warn' : tone;
}

function labelOf(channelName: string, raw: string | undefined, kind: QuotaSubItemModel['kind']): Pick<QuotaSubItemModel, 'labelKey' | 'labelText'> {
  const stripped = stripChannelPrefix(channelName, raw ?? '');
  const key = windowLabelKey(stripped) ?? windowLabelKey(raw);
  if (key) return { labelKey: key };
  if (!stripped || stripped.toLowerCase() === channelName.trim().toLowerCase() || isBare(stripped)) {
    if (kind === 'balance') return { labelKey: 'balance' };
    if (kind === 'budget') return { labelKey: 'budget' };
    return { labelKey: 'window' };
  }
  return { labelText: stripped };
}

function semanticLabel(window: UsageQuotaWindow, channelName: string): Pick<QuotaSubItemModel, 'labelKey' | 'labelText'> {
  const raw = window.label?.trim() || (typeof window.window === 'string' ? window.window : '');
  const stripped = stripChannelPrefix(channelName, raw);
  if (stripped && !isBare(stripped)) return { labelText: stripped };
  const kind = window.kind ?? inferKind(stripped, window.id);
  if (kind === 'rolling_5h') return { labelKey: 'fiveHours' };
  if (kind === 'weekly') return { labelKey: 'weekly' };
  if (kind === 'model_pool' && window.id && !isBare(window.id)) return { labelText: window.id };
  return {};
}

function isTimeWindow(item: QuotaSubItemModel): boolean {
  return item.kind === 'window' && (item.labelKey === 'fiveHours' || item.labelKey === 'weekly'
    || item.labelKey === 'monthly' || item.labelKey === 'session' || item.labelKey === 'dailyWindow'
    || item.windowKind === 'rolling_5h' || item.windowKind === 'daily' || item.windowKind === 'weekly'
    || item.windowKind === 'monthly' || item.windowKind === 'session');
}

function isFiveHour(item: QuotaSubItemModel): boolean {
  return item.labelKey === 'fiveHours' || item.windowKind === 'rolling_5h';
}

function isLongerWindow(item: QuotaSubItemModel): boolean {
  return item.labelKey === 'weekly' || item.labelKey === 'monthly' || item.windowKind === 'weekly' || item.windowKind === 'monthly';
}

/** A 5h window must not display a reset that belongs to a longer sibling window. */
function releaseCrossMappedReset(items: QuotaSubItemModel[], now: number): QuotaSubItemModel[] {
  const longer = new Set(items.filter(isLongerWindow).map(item => item.resetAt).filter((reset): reset is string => Boolean(reset)));
  return items.map(item => {
    if (!isFiveHour(item) || !item.resetAt || !longer.has(item.resetAt)) return item;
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
  if (items.length <= previewLimit) return { preview: [...items], hiddenCount: 0 };
  const bottleneck = items.find(item => item.bottleneck) ?? items[0];
  const ordered = bottleneck ? [bottleneck, ...items.filter(item => item.id !== bottleneck.id)] : [...items];
  return { preview: ordered.slice(0, previewLimit), hiddenCount: items.length - previewLimit };
}

function currencyRank(currency: string | undefined): number {
  if (currency === 'CNY') return 0;
  if (currency === 'USD') return 1;
  return 2;
}

function numeric(value: unknown): number | undefined {
  const number = typeof value === 'string' && value.trim() ? Number(value) : value;
  return typeof number === 'number' && Number.isFinite(number) ? number : undefined;
}

function text(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value : undefined;
}

function clampPercent(value: unknown): number | undefined {
  const number = numeric(value);
  return number === undefined ? undefined : Math.max(0, Math.min(100, number));
}

function creditsUsable(credits: UsageQuotaCredits | undefined): boolean {
  return Boolean(credits?.hasCredits && (credits.unlimited || (credits.balance ?? 0) > 0));
}

function futureReset(items: readonly QuotaSubItemModel[], now: number, preferredId?: string): string | undefined {
  const future = items.filter(item => item.kind === 'window' && timestamp(item.resetAt) > now);
  const preferred = future.find(item => item.id === preferredId && item.resetAt);
  if (preferred?.resetAt) return preferred.resetAt;
  return [...future].sort((left, right) => timestamp(left.resetAt) - timestamp(right.resetAt))[0]?.resetAt;
}

type CardDraft = {
  readonly id: string;
  readonly name: string;
  readonly channelId: string;
  readonly sourceKind: 'provider' | 'runtime';
  readonly planTier?: string;
  readonly freshness: QuotaChannelCardModel['freshness'];
  readonly refreshFailure?: string;
  readonly credits?: UsageQuotaCredits;
  readonly balances?: UsageQuotaChannel['balances'];
  readonly order: number;
  readonly runtime: ChannelRuntime;
  readonly activitySource?: 'codex' | 'claude_code' | 'antigravity';
  readonly stale: boolean;
  readonly subItems: QuotaSubItemModel[];
};

function assemble(draft: CardDraft, now: number): QuotaChannelCardModel {
  const base = {
    id: draft.id, name: draft.name, channelId: draft.channelId, sourceKind: draft.sourceKind,
    planTier: draft.planTier, freshness: draft.freshness, refreshFailure: draft.refreshFailure,
    credits: draft.credits, balances: draft.balances, order: draft.order, runtime: draft.runtime,
    activitySource: draft.activitySource, stale: draft.stale,
  };
  if (draft.freshness === 'unavailable') {
    return {
      ...base, tone: 'muted', summary: { kind: 'offline' },
      metric: { kind: 'pending', label: 'effectiveAvailability' },
      subItems: draft.subItems, preview: [], hiddenCount: 0, stale: false,
    };
  }
  const subItems = releaseCrossMappedReset(draft.subItems, now);
  const activeWindows = subItems.filter(item => item.kind === 'window' && !item.unavailable && item.remainingPct !== undefined);
  let bottleneckId: string | undefined;
  for (const item of activeWindows) {
    if (!bottleneckId || tighter(item, subItems.find(candidate => candidate.id === bottleneckId)!)) bottleneckId = item.id;
  }
  const marked = subItems.map(item => ({ ...item, bottleneck: item.id === bottleneckId }));
  const bottleneck = marked.find(item => item.bottleneck);
  const { preview, hiddenCount } = collapse(marked);
  const resetAt = futureReset(marked, now, bottleneck?.id);
  if (activeWindows.length) {
    const effective = Math.min(...activeWindows.map(item => item.remainingPct!));
    let tone = quotaHealth(effective);
    const labelKey = bottleneck?.labelKey;
    const labelText = bottleneck?.labelText;
    const full = activeWindows.every(item => item.remainingPct === 100);
    const pools = activeWindows.some(item => !isTimeWindow(item));
    let summary: QuotaChannelSummary = tone === 'danger'
      ? { kind: 'limited', labelKey, labelText, resetAt: bottleneck?.resetAt }
      : tone === 'warn'
        ? { kind: 'tight', labelKey, labelText, percent: effective }
        : { kind: 'healthy', count: activeWindows.length, subject: pools ? 'pools' : full ? 'full-windows' : 'windows', resetAt };
    if (tone === 'danger' && effective <= 0 && creditsUsable(draft.credits)) {
      tone = 'warn';
      const weekly = bottleneck?.labelKey === 'weekly' || bottleneck?.windowKind === 'weekly';
      summary = {
        kind: 'credits', weekly, unlimited: Boolean(draft.credits?.unlimited), balance: draft.credits?.balance,
        resetAt: bottleneck?.resetAt, labelKey, labelText,
      };
    }
    return {
      ...base, tone, summary, subItems: marked, preview, hiddenCount,
      metric: { kind: 'percent', value: effective, label: 'effectiveAvailability' },
    };
  }
  const balanceItems = marked.filter(item => item.kind === 'balance' && item.amount !== undefined);
  const primary = balanceItems[0];
  if (primary && primary.amount !== undefined) {
    const pure = marked.every(item => item.kind === 'balance');
    const unlabeled = Boolean(draft.balances?.some(balance => balance.currencyMissing) && !primary.currency);
    const paid = numeric(draft.balances?.find(balance => numeric(balance.paid) !== undefined)?.paid);
    const granted = numeric(draft.balances?.find(balance => numeric(balance.granted) !== undefined)?.granted);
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
          : { kind: 'balance', amount: primary.amount, currency: unlabeled ? undefined : primary.currency, pure, unlabeled, paid, granted };
    return {
      ...base, tone, summary, subItems: marked, preview, hiddenCount,
      metric: { kind: 'money', amount: primary.amount, currency: unlabeled ? undefined : primary.currency, label: 'availableBalance' },
    };
  }
  const budget = marked.find(item => item.kind === 'budget');
  if (!budget) {
    return {
      ...base, tone: 'muted', summary: { kind: 'unavailable' },
      metric: { kind: 'pending', label: 'effectiveAvailability' },
      subItems: marked, preview, hiddenCount,
    };
  }
  if (budget.unavailable || budget.remainingPct === undefined) {
    return {
      ...base, tone: 'muted', summary: { kind: 'pending' },
      metric: { kind: 'pending', label: 'remainingBudget' },
      subItems: marked, preview, hiddenCount,
    };
  }
  const tone = quotaHealth(budget.remainingPct);
  const remainingMoney = budget.limit != null && budget.amount != null ? budget.limit - budget.amount : undefined;
  const summary: QuotaChannelSummary = tone === 'danger'
    ? { kind: 'limited', labelKey: 'budget' }
    : tone === 'warn'
      ? { kind: 'tight', labelKey: 'budget', percent: budget.remainingPct }
      : { kind: 'healthy', count: 1, subject: 'budget' };
  return {
    ...base, tone, summary, subItems: marked, preview, hiddenCount,
    metric: remainingMoney != null
      ? { kind: 'money', amount: remainingMoney, currency: budget.currency, label: 'remainingBudget' }
      : { kind: 'percent', value: budget.remainingPct, label: 'remainingBudget' },
  };
}

function legacySubItems(name: string, items: readonly QuotaItem[]): QuotaSubItemModel[] {
  const windows = items.filter(item => item.kind === 'window' && !/^credits$/i.test(item.name ?? ''));
  const budgets = items.filter(item => item.kind === 'budget');
  const balances = items.filter(item => item.kind === 'balance' && item.amount !== undefined)
    .sort((left, right) => currencyRank(left.currency) - currencyRank(right.currency)
      || (right.amount ?? 0) - (left.amount ?? 0) || left.id.localeCompare(right.id));
  return [
    ...windows.map(item => {
      const label = labelOf(name, item.name, 'window');
      return {
        id: item.id, ...label, kind: 'window' as const,
        windowKind: inferKind(item.name),
        remainingPct: item.remaining, resetAt: item.reset, tone: subItemTone(item.remaining, item.fast),
        bottleneck: false, stale: item.stale,
      };
    }),
    ...budgets.map(item => ({
      id: item.id, ...labelOf(name, undefined, 'budget'), kind: 'budget' as const,
      remainingPct: item.remaining, amount: item.amount, currency: item.currency, limit: item.limit,
      tone: item.unavailable ? 'muted' as const : subItemTone(item.remaining, false),
      bottleneck: false, unavailable: item.unavailable, stale: item.stale,
    })),
    ...balances.map(item => ({
      id: item.id, ...labelOf(name, undefined, 'balance'), kind: 'balance' as const,
      amount: item.amount, currency: item.currency, tone: (item.amount ?? 0) <= 0 ? 'danger' as const : 'ok' as const,
      bottleneck: false, stale: item.stale,
    })),
  ];
}

function legacyBalances(snapshot: UnifiedUsageSnapshot): UsageQuotaChannel['balances'] {
  const balances = snapshot.l4.vendor?.balances;
  if (!balances?.length) return undefined;
  return balances.map(balance => ({
    currency: balance.currency ?? undefined,
    total: balance.total,
    paid: balance.paid,
    granted: balance.granted,
    currencyMissing: balance.currencyMissing,
  }));
}

function cardFromLegacy(groupId: string, provider: LlmProviderConfigView, snapshot: UnifiedUsageSnapshot, items: readonly QuotaItem[], order: number, now: number): QuotaChannelCardModel | undefined {
  const name = provider.name;
  const subItems = legacySubItems(name, items);
  if (!subItems.length) return undefined;
  const channelId = text(snapshot.l3.channelId) ?? provider.channelId ?? groupId;
  const runtime = channelRuntime(provider, channelId);
  const stale = items.some(item => item.stale) || snapshot.l3.freshness === 'stale' || snapshot.l4.vendor?.freshness === 'stale';
  return assemble({
    id: groupId, name, channelId, sourceKind: snapshot.l3.sourceKind === 'runtime' ? 'runtime' : 'provider',
    planTier: text(snapshot.l3.planTier), freshness: stale ? 'stale' : 'fresh',
    refreshFailure: text(snapshot.l3.refreshFailure) ?? text(snapshot.l4.vendor?.refreshFailure),
    credits: snapshot.l3.credits, balances: legacyBalances(snapshot), order, runtime,
    activitySource: runtime === 'peer' ? undefined : runtime, stale, subItems,
  }, now);
}

function windowRemaining(window: UsageQuotaWindow): number | undefined {
  if (window.available === false) return undefined;
  const remaining = clampPercent(window.remainingPercent);
  if (remaining !== undefined) return remaining;
  const used = clampPercent(window.usedPercent);
  return used === undefined ? undefined : clampPercent(100 - used);
}

function isQuotaWindow(value: unknown): value is UsageQuotaWindow {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function cardFromQuota(entry: UsageQuotaChannel, id: string, name: string, order: number, provider: LlmProviderConfigView | undefined, now: number): QuotaChannelCardModel | undefined {
  const channelId = entry.channelId;
  const display = entry.sourceKind === 'runtime' && !provider?.name ? runtimeDisplayName(channelId) : name;
  const windows = entry.windows.filter(isQuotaWindow).filter(window => !isCreditsWindow(window)).map((window, index) => {
    const available = window.available !== false;
    const remaining = windowRemaining(window);
    const kind = window.kind ?? inferKind(window.label, window.id);
    return {
      id: `${channelId}:window:${window.id}:${index}`,
      ...semanticLabel(window, display),
      windowKind: kind, windowId: window.id, kind: 'window' as const,
      remainingPct: remaining,
      resetAt: text(window.resetsAt) ?? text(window.reset),
      tone: available ? quotaHealth(remaining) : 'muted' as const,
      bottleneck: false, unavailable: !available, stale: entry.freshness === 'stale',
    };
  });
  const balances = [...(entry.balances ?? [])].sort((left, right) => currencyRank(left.currency) - currencyRank(right.currency));
  const balanceItems = balances.flatMap((balance, index) => {
    const amount = numeric(balance.total);
    if (amount === undefined) return [];
    return [{
      id: `${channelId}:balance:${index}`, ...labelOf(display, undefined, 'balance'), kind: 'balance' as const,
      amount, currency: balance.currencyMissing ? undefined : balance.currency,
      tone: amount <= 0 ? 'danger' as const : 'ok' as const, bottleneck: false, stale: entry.freshness === 'stale',
    }];
  });
  const runtime = channelRuntime(provider, channelId);
  return assemble({
    id, name: display, channelId, sourceKind: entry.sourceKind, planTier: entry.planTier,
    freshness: entry.freshness, refreshFailure: entry.refreshFailure, credits: entry.credits,
    balances: entry.balances, order, runtime, activitySource: runtime === 'peer' ? undefined : runtime,
    stale: entry.freshness === 'stale', subItems: [...windows, ...balanceItems],
  }, now);
}

function sameSubscription(channelId: string, provider: LlmProviderConfigView | undefined): boolean {
  return channelId === 'openai' || channelId === 'codex' || provider?.authMethod === 'oauth_chatgpt' || provider?.channelId === 'openai';
}

export function groupQuotaEntriesByChannel(channels: readonly ChannelUsage[], options: {
  readonly now?: number;
  readonly loading?: boolean;
  readonly refreshFailed?: boolean;
  readonly runtimeSnapshot?: UnifiedUsageSnapshot;
  readonly suppressRuntimeCodex?: boolean;
} = {}): QuotaChannelProjection {
  const now = options.now ?? Date.now();
  const grouped = new Map<string, { name: string; provider: LlmProviderConfigView; items: QuotaItem[]; order: number; snapshot: UnifiedUsageSnapshot }>();
  for (const [order, channel] of channels.entries()) {
    const current = grouped.get(channel.groupId) ?? {
      name: channel.provider.name, provider: channel.provider, items: [], order, snapshot: channel.snapshot,
    };
    current.items.push(...quotaItems([channel], now));
    current.snapshot = channel.snapshot;
    grouped.set(channel.groupId, current);
  }
  const seenInGroup = new Set<string>();
  const seenProviderChannels = new Set<string>();
  let suppressCodex = options.suppressRuntimeCodex === true;
  const cards: QuotaChannelCardModel[] = [];
  for (const [groupId, group] of grouped) {
    const projected = group.snapshot.quotaChannels;
    if (projected) {
      const providerCards = projected.filter(entry => entry.sourceKind !== 'runtime');
      const entries = providerCards.length ? providerCards : projected.filter(entry => entry.sourceKind === 'runtime');
      for (const entry of entries) {
        const key = `${groupId}:${entry.channelId}`;
        if (seenInGroup.has(key)) continue;
        const card = cardFromQuota(entry, groupId, group.name, group.order, group.provider, now);
        if (!card) continue;
        seenInGroup.add(key);
        seenProviderChannels.add(entry.channelId);
        if (sameSubscription(entry.channelId, group.provider)) suppressCodex = true;
        cards.push(card);
      }
      continue;
    }
    const card = cardFromLegacy(groupId, group.provider, group.snapshot, group.items, group.order, now);
    if (!card || seenInGroup.has(`${groupId}:${card.channelId}`)) continue;
    seenInGroup.add(`${groupId}:${card.channelId}`);
    seenProviderChannels.add(card.channelId);
    if (sameSubscription(card.channelId, group.provider)) suppressCodex = true;
    cards.push(card);
  }
  let runtimeOrder = grouped.size;
  for (const entry of options.runtimeSnapshot?.quotaChannels ?? []) {
    if (entry.sourceKind !== 'runtime' || seenProviderChannels.has(entry.channelId)) continue;
    if (entry.channelId === 'codex' && (suppressCodex || seenProviderChannels.has('openai'))) continue;
    const card = cardFromQuota(entry, `runtime:${entry.channelId}`, runtimeDisplayName(entry.channelId), runtimeOrder, undefined, now);
    runtimeOrder += 1;
    if (!card) continue;
    seenProviderChannels.add(entry.channelId);
    cards.push(card);
  }
  cards.sort((left, right) => {
    const offline = Number(left.freshness === 'unavailable') - Number(right.freshness === 'unavailable');
    if (offline) return offline;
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

function piece(item: Pick<QuotaSubItemModel, 'labelKey' | 'labelText' | 'windowKind' | 'windowId'>, t: Presenter, locale: string): string {
  if (item.labelText) return item.labelText;
  const zh = locale.toLowerCase().startsWith('zh');
  if (item.windowKind === 'daily') return zh ? '每日窗口' : 'Daily';
  if (item.windowKind === 'monthly' && item.windowId === '30d') return zh ? '30 天' : '30d';
  if (item.windowKind === 'monthly') return zh ? '每月窗口' : 'Monthly';
  if (item.windowKind === 'session') return zh ? '会话窗口' : 'Session';
  if (item.windowKind === 'key_limit') return zh ? 'Key 限额' : 'Key limit';
  if (item.windowKind === 'mcp') {
    if (item.windowId === 'mcp_monthly') return zh ? 'MCP 月度' : 'MCP monthly';
    if (item.windowId === 'mcp_weekly') return zh ? 'MCP 每周' : 'MCP weekly';
    if (item.windowId === 'mcp_5h') return 'MCP 5h';
    return zh ? 'MCP 额度' : 'MCP allowance';
  }
  if (item.windowKind === 'model_pool') {
    if (item.windowId && !isBare(item.windowId)) return item.windowId;
    return zh ? '模型池' : 'Model pool';
  }
  if (item.labelKey === 'fiveHours') return t('projectAgent.usageQuota.fiveHours');
  if (item.labelKey === 'weekly') return t('projectAgent.usageQuota.weekly');
  if (item.labelKey === 'monthly') return t('projectAgent.usageQuota.monthly');
  if (item.labelKey === 'session') return zh ? '会话窗口' : t('projectAgent.usageQuota.session');
  if (item.labelKey === 'dailyWindow') return t('projectAgent.usageQuota.dailyWindow');
  if (item.labelKey === 'budget') return t('projectAgent.usageQuota.budget');
  if (item.labelKey === 'balance') return t('projectAgent.usageQuota.balanceMark');
  return zh ? '额度窗口' : t('projectAgent.usageQuota.window');
}

export type PresentedQuotaRow = {
  readonly id: string;
  readonly label: string;
  readonly valueText: string;
  readonly resetText: string;
  readonly tone: QuotaHealth;
  readonly bottleneck: boolean;
  readonly percent?: number;
  readonly unavailable?: boolean;
};

export type PresentedQuotaCredits = {
  readonly label: string;
  readonly value: string;
  readonly detail?: string;
};

export function presentQuotaChannel(card: QuotaChannelCardModel, t: Presenter, locale: string, now: number, expanded = false): {
  readonly summary: string;
  readonly navSummary: string;
  readonly metricText: string;
  readonly metricLabel: string;
  readonly rows: readonly PresentedQuotaRow[];
  readonly hiddenCount: number;
  readonly staleNote?: string;
  readonly staleTitle?: string;
  readonly credits?: PresentedQuotaCredits;
} {
  const zh = locale.toLowerCase().startsWith('zh');
  const label = (item: Pick<QuotaSubItemModel, 'labelKey' | 'labelText' | 'windowKind' | 'windowId'>) => piece(item, t, locale);
  const count = (value: number | undefined) => new Intl.NumberFormat(locale).format(value ?? 0);
  const summary = (() => {
    const current = card.summary;
    if (current.kind === 'credits') {
      const amount = current.unlimited
        ? (zh ? '无限积分可用' : 'unlimited credits left')
        : (zh ? `仍有 ${count(current.balance)} 积分可用` : `${count(current.balance)} credits left`);
      const lead = current.weekly
        ? (zh ? '每周已用完' : 'Weekly exhausted')
        : (zh ? `${label(current)}已用完` : `${label(current)} exhausted`);
      const reset = formatResetCountdown(current.resetAt, now, locale, 'full');
      return reset ? `${lead} · ${amount} · ${reset}` : `${lead} · ${amount}`;
    }
    if (current.kind === 'limited') {
      const name = label(current);
      const reset = formatResetCountdown(current.resetAt, now, locale, 'full');
      return reset
        ? t('projectAgent.usageQuota.summaryLimited', { label: name, reset })
        : t('projectAgent.usageQuota.summaryExhausted', { label: name });
    }
    if (current.kind === 'tight') return t('projectAgent.usageQuota.summaryTight', { label: label(current), percent: Math.round(current.percent) });
    if (current.kind === 'healthy' && current.resetAt) {
      const reset = formatResetCountdown(current.resetAt, now, locale, 'full');
      return zh ? `额度充足 · ${reset}` : `Allowance healthy · ${reset}`;
    }
    if (current.kind === 'healthy' && current.subject === 'full-windows') return t('projectAgent.usageQuota.summaryFullWindows', { count: current.count });
    if (current.kind === 'healthy' && current.subject === 'budget') return t('projectAgent.usageQuota.summaryBudgetHealthy');
    if (current.kind === 'healthy') return t('projectAgent.usageQuota.summaryHealthyWindows', { count: current.count });
    if (current.kind === 'balance') {
      if (current.unlabeled) return zh ? '币种未标注' : 'Currency not labeled';
      if (current.pure && current.paid !== undefined && current.granted !== undefined) {
        const paid = formatMoney(current.paid, current.currency, locale);
        const granted = formatMoney(current.granted, current.currency, locale);
        return zh ? `充值 ${paid} · 赠送 ${granted}` : `Paid ${paid} · Granted ${granted}`;
      }
      if (current.pure) return zh ? '余额充足' : 'Balance available';
      return t('projectAgent.usageQuota.summaryBalance', { amount: formatMoney(current.amount, current.currency, locale) });
    }
    if (current.kind === 'offline') return refreshFailureText(card.refreshFailure, locale);
    if (current.kind === 'pending') return t('projectAgent.usageQuota.loadingQuotas');
    return zh ? '暂不可用' : 'Unavailable';
  })();
  const navSummary = card.summary.kind === 'credits'
    ? (zh
      ? `${card.summary.weekly ? '周已用完' : `${label(card.summary)}已用完`} · ${card.summary.unlimited ? '无限积分' : `${count(card.summary.balance)} 积分`}`
      : `${card.summary.weekly ? 'Weekly used up' : `${label(card.summary)} used up`} · ${card.summary.unlimited ? 'unlimited credits' : `${count(card.summary.balance)} credits`}`)
    : summary;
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
  const balanceOnly = card.subItems.length > 0 && card.subItems.every(item => item.kind === 'balance');
  const source = (expanded ? card.subItems : card.preview).filter(item => !(balanceOnly && item.kind === 'balance'));
  const rows = source.map(item => {
    const money = item.amount !== undefined ? formatMoney(item.amount, item.currency, locale) : undefined;
    const valueText = item.unavailable
      ? (zh ? '暂不可用' : 'Unavailable')
      : item.kind === 'budget' && item.limit != null && item.amount != null && item.remainingPct !== undefined
        ? t('projectAgent.usageQuota.budgetRemaining', {
          amount: formatMoney(item.limit - item.amount, item.currency, locale),
          limit: formatMoney(item.limit, item.currency, locale),
        })
        : item.kind === 'balance'
          ? money ?? '—'
          : item.remainingPct === undefined ? '—' : `${Math.round(item.remainingPct)}%`;
    const resetText = item.unavailable
      ? ''
      : item.kind === 'window'
        ? formatResetCountdown(item.resetAt, now, locale, 'compact')
        : item.kind === 'balance'
          ? t('projectAgent.usageQuota.balanceMark')
          : t('projectAgent.usageQuota.budgetMark');
    return {
      id: item.id, label: label(item), valueText, resetText, tone: item.tone, bottleneck: item.bottleneck,
      percent: item.unavailable ? undefined : item.remainingPct, unavailable: item.unavailable,
    };
  });
  const credits = creditsUsable(card.credits) ? {
    label: zh ? '可用积分' : 'Available credits',
    value: card.credits?.unlimited ? (zh ? '无限制' : 'Unlimited') : count(card.credits?.balance),
    detail: (card.credits?.resetTokensRemaining ?? 0) > 0
      ? [
        zh ? `可重置速率限制 ${card.credits?.resetTokensRemaining} 次` : `${card.credits?.resetTokensRemaining} rate-limit resets left`,
        (() => {
          const expiry = formatResetCountdown(card.credits?.nextResetTokenExpiresAt, now, locale, 'compact');
          if (!expiry) return '';
          return zh ? `${expiry}后过期` : `expires in ${expiry}`;
        })(),
      ].filter(Boolean).join(' · ')
      : undefined,
  } : undefined;
  return {
    summary, navSummary, metricText, metricLabel, rows, hiddenCount: expanded ? 0 : card.hiddenCount, credits,
    staleNote: card.freshness !== 'stale' ? undefined
      : card.refreshFailure
        ? (zh ? '显示缓存 · 刷新失败' : 'Cached · refresh failed')
        : (zh ? '显示缓存' : 'Cached'),
    staleTitle: card.freshness === 'stale' && card.refreshFailure ? refreshFailureText(card.refreshFailure, locale) : undefined,
  };
}
