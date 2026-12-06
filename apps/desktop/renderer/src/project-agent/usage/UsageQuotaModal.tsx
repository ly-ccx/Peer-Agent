import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import type { LlmProviderConfigView } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../../app/components/Overlay';
import { PeerIcon, type PeerIconName } from '../../ui/icons/PeerIcon';
import { readLocalUsageLogsOptIn, useLocalUsageLogsOptIn, writeLocalUsageLogsOptIn } from '../../settings/unifiedUsage';
import { UsageActivityChart, type UsageMetric } from './UsageActivityChart';
import {
  activeDays, activitySources, activityTotals, balanceTotals, currencyAmounts, formatCurrencyTotals, formatMoney,
  formatTokens, hasQuotaAlert, localLogOff, needsBudgetSetup, quotaItems, quotaTone, timestamp,
  type QuotaItem, type QuotaTone, type UsagePeriod, type UsageScope,
} from './usageQuotaModel';
import { channelFailed, useUsageQuotaRead } from './useUsageQuotaRead';
import './usage-quota-modal.css';

const noProviders: readonly LlmProviderConfigView[] = [];
const periods = ['30d', '7d', 'daily'] as const;
const periodKeys = { '30d': 'projectAgent.usageQuota.days30', '7d': 'projectAgent.usageQuota.days7', daily: 'projectAgent.usageQuota.today' } as const;
const sourceIcons: Record<UsageScope, PeerIconName> = {
  overview: 'blocks', peer: 'usagePeer', codex: 'usageCodex', claude_code: 'usageClaude', vendor: 'usageVendor',
};

function resetLabel(reset: string | undefined, now: number): string {
  const remaining = Math.ceil((timestamp(reset) - now) / 60_000);
  if (!Number.isFinite(remaining) || remaining <= 0) return '';
  const days = Math.floor(remaining / 1440);
  const hours = Math.floor(remaining / 60) % 24;
  return days > 0 ? `${days}d ${hours}h` : hours > 0 ? `${hours}h ${remaining % 60}m` : `${remaining}m`;
}

function windowKey(name: string | undefined) {
  switch (name?.toLowerCase()) {
    case 'primary_window':
    case '5h': return 'fiveHours';
    case 'secondary_window':
    case 'weekly': return 'weekly';
    case 'monthly': return 'monthly';
    case 'session': return 'session';
    default: return 'window';
  }
}

function Gauge({ title, percent, tone = 'muted', detail, description }: {
  title: string;
  percent?: number;
  tone?: QuotaTone;
  detail: ReactNode;
  description?: string;
}) {
  return <div className="usage-quota-item" data-tone={tone} title={description ?? title}>
    <div className="usage-quota-ring">
      <svg viewBox="0 0 44 44" aria-hidden="true">
        <circle className="usage-quota-ring-track" cx="22" cy="22" r="17.5" />
        {percent !== undefined && percent > 0 && <circle className="usage-quota-ring-arc" cx="22" cy="22" r="17.5"
          pathLength="100" strokeDasharray="100" strokeDashoffset={100 - percent} />}
      </svg>
      <span>{percent === undefined ? '—' : `${Math.round(percent)}%`}</span>
    </div>
    <div className="usage-quota-item-info">
      <strong className="usage-quota-item-title">{title}</strong>
      <div className="usage-quota-item-status">{detail}</div>
    </div>
  </div>;
}

function AccountGauge({ item, t, locale, name, now }: {
  item: QuotaItem;
  t: I18nRuntime['t'];
  locale: string;
  name: string;
  now: number;
}) {
  const tone = item.fast && quotaTone(item.remaining) === 'ok' ? 'warn' : quotaTone(item.remaining);
  const money = (amount: number) => formatMoney(amount, item.currency, locale);
  const observed = timestamp(item.observedAt);
  const actuallyObserved = Number.isFinite(observed) ? new Date(observed).toLocaleString(locale) : '';

  const staleLabel = item.stale && actuallyObserved
    ? <small title={actuallyObserved}>{t('projectAgent.usageQuota.observedEarlier', { at: new Date(observed).toLocaleTimeString(locale) })}</small>
    : null;
  if (item.kind === 'window') {
    const key = windowKey(item.name);
    const title = `${name} · ${key === 'window' && item.name ? item.name : t(`projectAgent.usageQuota.${key}`)}`;
    const status = t(item.remaining === undefined ? 'projectAgent.usageQuota.quotaPending'
      : tone === 'danger' ? 'projectAgent.usageQuota.low' : item.fast ? 'projectAgent.usageQuota.fast'
        : tone === 'warn' ? 'projectAgent.usageQuota.limited'
          : item.remaining >= 85 ? 'projectAgent.usageQuota.available' : 'projectAgent.usageQuota.steady');
    const reset = resetLabel(item.reset, now);
    return <Gauge title={title} percent={item.remaining} tone={tone}
      description={[title, item.channel !== name ? item.channel : '', item.metadata, actuallyObserved].filter(Boolean).join(' · ')}
      detail={<>
        <strong className="usage-quota-state"><i aria-hidden="true" />{status}</strong>
        {reset && !staleLabel && <span className="usage-quota-reset"><PeerIcon name="refresh" size={10} />{reset}</span>}
        {staleLabel}
      </>} />;
  }

  if (item.kind === 'budget') {
    const title = `${item.channel} · ${t('projectAgent.usageQuota.budget')}`;
    if (item.unavailable) return <Gauge title={title} detail={t('projectAgent.usageQuota.quotaPending')} />;
    const status = t(item.partial ? 'projectAgent.usageQuota.partial' : 'projectAgent.usageQuota.budgetEstimate');
    const detail = item.limit != null && item.amount != null && item.remaining !== undefined
      ? t('projectAgent.usageQuota.budgetRemaining', { amount: money(item.limit - item.amount), limit: money(item.limit) })
      : item.amount !== undefined ? t('projectAgent.usageQuota.budgetSpend', { amount: money(item.amount) })
        : t('projectAgent.usageQuota.quotaPending');
    return <Gauge title={title} percent={item.remaining} tone={tone}
      description={`${title} · ${status} · ${detail}`}
      detail={<><strong className="usage-quota-state"><i aria-hidden="true" />{status}</strong><span>{detail}</span></>} />;
  }

  const title = `${item.channel} · ${t(item.kind === 'balance' ? 'projectAgent.usageQuota.balance' : 'projectAgent.usageQuota.spend')}`;
  const amount = item.amount === undefined ? '—' : money(item.amount);
  return <Gauge title={title} detail={<><strong>{amount}</strong>{staleLabel}</>} description={`${title} · ${amount}`} />;
}

export function UsageQuotaModal({ i18n, isZh, trigger, onClose, onAlertChange, onOpenUsageSettings, providers = noProviders }: {
  readonly providers?: readonly LlmProviderConfigView[];
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly trigger: RefObject<HTMLButtonElement | null>;
  readonly onClose: () => void;
  readonly onAlertChange: (alert: boolean) => void;
  readonly onOpenUsageSettings: (trigger?: HTMLButtonElement) => void;
}) {
  const [period, setPeriod] = useState<UsagePeriod>('30d');
  const [scope, setScope] = useState<UsageScope>('overview');
  const [metric, setMetric] = useState<UsageMetric>('cost');
  const [saveFailed, setSaveFailed] = useState(false);
  const [clock, setClock] = useState(() => Date.now());
  const goToSettings = useRef(false);
  const logs = useLocalUsageLogsOptIn();
  const { read, accounts, refresh, retry, invalidate } = useUsageQuotaRead(period, logs, providers);
  const t = i18n.t;
  const locale = isZh ? 'zh-CN' : 'en-US';
  const names = { overview: t('projectAgent.usageQuota.overview'), peer: t('projectAgent.usageQuota.peer'),
    codex: 'Codex', claude_code: 'Claude Code', vendor: t('projectAgent.usageQuota.vendor') };
  const titles = { overview: t('projectAgent.usageQuota.overviewTitle'), peer: t('projectAgent.usageQuota.peerTitle'), vendor: t('projectAgent.usageQuota.vendorTitle'),
    codex: t('projectAgent.usageQuota.cliTitle', { name: 'Codex CLI' }), claude_code: t('projectAgent.usageQuota.cliTitle', { name: names.claude_code }) };
  const rangeLabel = t(periodKeys[period]);
  const snapshot = read.snapshot;
  const daily = activeDays(snapshot?.daily, period);
  const all = activityTotals(daily);
  const sources = scope === 'overview' ? activitySources.filter(source => source === 'peer' || logs.includes(source) || daily.some(day => day.bySource[source]))
    : scope === 'vendor' ? [] : [scope];
  const totals = scope === 'overview' ? all : activityTotals(scope === 'vendor' ? [] : daily, sources[0]);
  const now = Math.max(clock, Date.now());
  const items = quotaItems(accounts.channels, now);
  const hasUpcomingReset = items.some(item => item.kind === 'window' && timestamp(item.reset) > now);
  useEffect(() => {
    if (!hasUpcomingReset) return;
    const timer = window.setInterval(() => setClock(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, [hasUpcomingReset]);
  const visibleItems = items.filter(item => scope === 'overview' || scope === item.scope
    || (scope === 'peer' && (item.kind === 'balance' || item.kind === 'spend'))
    || (scope === 'vendor' && item.kind === 'budget'));
  const vendorItems = items.filter(item => item.scope === 'vendor');
  const balances = [...balanceTotals(vendorItems)].map(([currency, value]) => formatMoney(value, currency, locale)).join(' · ');
  const failures = accounts.outcomes.filter(channelFailed);
  const alert = hasQuotaAlert(snapshot, accounts.channels, items);
  const loading = Boolean(read.loading || accounts.loading);
  const apiScope = scope === 'overview' || scope === 'peer' || scope === 'vendor';
  const showBudgetSetup = apiScope && (scope === 'peer' || !visibleItems.length) && needsBudgetSetup(items, accounts.loading, accounts.directoryFailed === true || failures.length > 0);
  const showCache = scope !== 'vendor' && (apiScope || totals.cacheHitRate !== undefined);
  const pendingWindows = !apiScope && !visibleItems.some(item => item.kind === 'window' && item.remaining !== undefined)
    ? ([scope === 'claude_code' ? 'session' : 'fiveHours', 'weekly'] as const).filter(key =>
      !visibleItems.some(item => windowKey(item.name) === key))
    : [];
  const logDisabled = localLogOff(scope, logs);
  useEffect(() => {
    if (alert || !loading) onAlertChange(alert);
  }, [alert, loading, onAlertChange]);

  const navRow = (key: UsageScope) => {
    const overview = key === 'overview';
    const cli = key === 'codex' || key === 'claude_code';
    const rowTotals = activityTotals(daily, cli || key === 'peer' ? key : undefined);
    const matching = items.filter(item => item.scope === key && item.remaining !== undefined);
    const lowest = matching.reduce<QuotaItem | undefined>((lowest, item) =>
      !lowest || item.remaining! < lowest.remaining! ? item : lowest, undefined);
    const remaining = lowest?.remaining;
    const api = formatCurrencyTotals(rowTotals.apiActual, locale);
    const equivalent = formatCurrencyTotals(rowTotals.subscriptionEquivalent, locale);
    const detail = key === 'vendor' ? balances || (accounts.loading ? t('projectAgent.usageQuota.refreshing') : '—') : [
      api, equivalent && t('projectAgent.usageQuota.subscriptionTotal', { amount: equivalent }),
    ].filter(Boolean).join(' · ') || (rowTotals.observations ? `${formatTokens(rowTotals.tokens, 'en-US')} Tokens`
      : localLogOff(key, logs) ? t('projectAgent.usageQuota.logsOff') : '—');
    const summary = remaining === undefined ? '' : `${Math.round(remaining)}%`;
    const tone = lowest?.fast && quotaTone(remaining) === 'ok' ? 'warn' : quotaTone(remaining);
    return <button key={key} className="usage-quota-nav-row" type="button" aria-pressed={scope === key}
      onClick={() => setScope(key)} title={overview ? names[key] : [names[key], detail, summary].filter(Boolean).join(' · ')}>
      <span className="usage-quota-nav-icon" data-series={key}><PeerIcon name={sourceIcons[key]} size={16} /></span>
      <span className="usage-quota-nav-meta">
        <strong>{names[key]}</strong>
        {!overview && detail && <small>{detail}</small>}
      </span>
      {summary && <span className="usage-quota-nav-value" data-tone={tone}>{summary}</span>}
    </button>;
  };

  const [primaryCost, ...extraCosts] = currencyAmounts(all.apiActual, locale);
  const subscriptionTotal = formatCurrencyTotals(all.subscriptionEquivalent, locale);
  const secondaryCost = [
    extraCosts.length > 0 ? `+ ${extraCosts.join(' · ')}` : '',
    subscriptionTotal ? t('projectAgent.usageQuota.subscriptionTotal', { amount: subscriptionTotal }) : '',
  ].filter(Boolean).join(' · ');
  const observations = snapshot ? [snapshot.l1, ...snapshot.l2.map(item => item.observation)] : [];
  const partial = observations.some(item => item.status === 'partial' || item.status === 'unavailable' || item.coverage?.partial);
  const stale = read.stale || (snapshot && now - timestamp(snapshot.observedAt) > 5 * 60_000);
  const interruptions = new Set([...(snapshot?.interruptions ?? []), ...accounts.channels.flatMap(channel => channel.snapshot.interruptions)]
    .map(item => item.runtimeIdentity.attemptId));
  const methodology = [
    snapshot?.catalogVersion && t('projectAgent.usageQuota.catalog', { version: snapshot.catalogVersion }),
    t('projectAgent.usageQuota.localOnly'),
    subscriptionTotal && t('projectAgent.usageQuota.subscriptionNote'),
    all.missingPrices > 0 && t('projectAgent.usageQuota.missingPriceNote', { count: all.missingPrices.toLocaleString(locale) }),
    partial && t('projectAgent.usageQuota.partial'),
    t('projectAgent.usageQuota.diagnosticsHint'),
  ].filter(Boolean).join(' · ');
  const grid = useRef<HTMLDivElement>(null);
  const refreshControl = useRef<HTMLButtonElement>(null);
  const failureSummary = useRef<HTMLElement>(null);
  const retryFocus = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (retryFocus.current && !failures.some(outcome => outcome.groupId === retryFocus.current)) {
      retryFocus.current = null;
      if (document.activeElement === document.body) (failureSummary.current ?? refreshControl.current)?.focus();
    }
  });
  const [scrollable, setScrollable] = useState(false);
  const [canScroll, setCanScroll] = useState(false);
  const updateScrollHint = () => {
    const node = grid.current;
    if (node) {
      setScrollable(node.scrollHeight - node.clientHeight > 2);
      setCanScroll(node.scrollHeight - node.clientHeight - node.scrollTop > 2);
    }
  };
  useLayoutEffect(updateScrollHint);
  useEffect(() => {
    if (!grid.current || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(updateScrollHint);
    observer.observe(grid.current);
    return () => observer.disconnect();
  }, []);
  const localLoading = scope !== 'vendor' && Boolean(read.loading && !snapshot);
  const relevantLocal = observations.filter(observation => sources.includes(observation.source ?? 'peer'));
  const localUnavailable = scope !== 'vendor' && !read.loading && Boolean(
    read.error && !snapshot || snapshot && (!snapshot.daily
      || relevantLocal.length > 0 && relevantLocal.every(layer => layer.status === 'unavailable')),
  );
  const enableLog = () => {
    if (logDisabled) setSaveFailed(!writeLocalUsageLogsOptIn([...readLocalUsageLogsOptIn(), scope]));
  };

  return <Overlay
    ariaLabel={t('projectAgent.usageQuota.title')}
    panelClassName="usage-quota-modal"
    backdropClassName="usage-quota-backdrop"
    restoreFocusRef={trigger}
    onRequestClose={() => { invalidate(); return true; }}
    onClose={() => {
      onClose();
      if (goToSettings.current) onOpenUsageSettings(trigger.current ?? undefined);
    }}
  >
    {({ requestClose }) => {
      const openSettings = () => {
        goToSettings.current = true;
        requestClose();
      };
      const refreshButton = <button ref={refreshControl} className="usage-quota-refresh" type="button" aria-disabled={loading} onClick={() => {
        if (!loading) refresh();
      }}><span className={loading ? 'motion-spin' : undefined}><PeerIcon name="refresh" size={12} /></span>{t('projectAgent.usageQuota.refresh')}</button>;
      const accountGauge = (item: QuotaItem) => <AccountGauge key={item.id} item={item} t={t} locale={locale}
        name={item.scope === 'vendor' ? item.channel : names[item.scope]} now={now} />;

      return <>
        <aside className="usage-quota-nav">
          <h2 tabIndex={-1} data-overlay-autofocus>{t('projectAgent.usageQuota.title')}</h2>
          <div className="usage-quota-period">
            <select aria-label={t('projectAgent.usageQuota.period')} value={period} onChange={event => {
              const next = periods.find(value => value === event.currentTarget.value);
              if (next) setPeriod(next);
            }}>{periods.map(value => <option key={value} value={value}>{t(periodKeys[value])}</option>)}</select>
            <PeerIcon name="chevronDown" size={12} />
          </div>
          <nav className="usage-quota-nav-list" aria-label={t('projectAgent.usageQuota.engines')}>
            {navRow('overview')}
            <p>{t('projectAgent.usageQuota.engines')}</p>
            {activitySources.map(navRow)}
            {(accounts.hasApi || vendorItems.length > 0 || scope === 'vendor') && navRow('vendor')}
          </nav>
          <div className="usage-quota-total">
            <span>{t('projectAgent.usageQuota.total', { period: rangeLabel })}</span>
            <strong>{primaryCost ?? '—'}</strong>
            {secondaryCost && <span>{secondaryCost}</span>}
            {snapshot?.daily && <span>{t('projectAgent.usageQuota.totalsNote', {
              tokens: formatTokens(all.tokens, 'en-US'), sessions: all.sessions.toLocaleString(locale),
            })}</span>}
            <button className="usage-quota-settings" type="button" onClick={openSettings}>
              {t('projectAgent.usageQuota.settings')}<PeerIcon name="arrowRight" size={12} />
            </button>
          </div>
        </aside>
        <main className="usage-quota-content">
          <header className="usage-quota-header">
            <h3>{titles[scope]}</h3>
            {refreshButton}
            <button className="pa-overlay-close" type="button" aria-label={t('projectAgent.usageQuota.close')} title={t('projectAgent.usageQuota.close')} onClick={requestClose}>
              <PeerIcon name="close" size={14} />
            </button>
          </header>
          <div className="usage-quota-upper">
            <div className="usage-quota-grid-wrap" data-more={canScroll || undefined}>
              <div ref={grid} className="usage-quota-grid" tabIndex={scrollable ? 0 : undefined}
                aria-label={t('projectAgent.usageQuota.title')} onScroll={updateScrollHint}>
                {visibleItems.filter(item => item.kind === 'window' || item.kind === 'budget').map(accountGauge)}
                {pendingWindows.map(key => <Gauge key={key} title={t(`projectAgent.usageQuota.${key}`)}
                  detail={t(accounts.loading ? 'projectAgent.usageQuota.refreshing' : 'projectAgent.usageQuota.quotaPending')} />)}
                {showCache && <Gauge title={t('projectAgent.usageQuota.cacheRate')}
                  percent={totals.cacheHitRate} tone={totals.cacheHitRate === undefined ? 'muted' : 'ok'}
                  detail={totals.cacheHitRate === undefined ? t(localLoading ? 'projectAgent.usageQuota.refreshing' : localUnavailable
                    ? 'projectAgent.usageQuota.unavailable' : 'projectAgent.usageQuota.noCacheData') : rangeLabel} />}
                {showBudgetSetup && <Gauge title={t('projectAgent.usageQuota.noBudget')} detail={
                  <button className="usage-quota-settings" type="button" onClick={openSettings}>
                    {t('projectAgent.usageQuota.setBudget')}<PeerIcon name="arrowRight" size={12} />
                  </button>
                } />}
                {apiScope && !visibleItems.length && !showBudgetSetup && <Gauge title={t('projectAgent.usageQuota.budget')}
                  detail={t(accounts.loading ? 'projectAgent.usageQuota.refreshing' : 'projectAgent.usageQuota.quotaPending')} />}
                {visibleItems.filter(item => item.kind === 'balance' || item.kind === 'spend').map(accountGauge)}
              </div>
              {canScroll && <span className="usage-quota-scroll-hint" aria-hidden="true">
                <PeerIcon name="chevronDown" size={12} />
              </span>}
            </div>
            {failures.length > 0 && <details className="usage-quota-errors">
              <summary ref={failureSummary}><PeerIcon name="chevronDown" size={12} />{t('projectAgent.usageQuota.channelFailures', { count: failures.length })}</summary>
              <ul>{failures.map(outcome => <li key={outcome.groupId}>
                <span><strong>{outcome.name}</strong> · {t(`projectAgent.usageQuota.status.${outcome.status}`)}
                  <small>{new Date(outcome.at).toLocaleTimeString(locale)}</small></span>
                <button type="button" aria-disabled={outcome.reading === true}
                  onClick={event => {
                    if (!outcome.reading) {
                      retryFocus.current = document.activeElement === event.currentTarget ? outcome.groupId : null;
                      retry(outcome.groupId);
                    }
                  }}>
                  {t(outcome.reading ? 'projectAgent.usageQuota.refreshing' : 'projectAgent.usageQuota.retryChannel')}
                </button>
              </li>)}</ul>
            </details>}
            {logDisabled && <div className="usage-quota-opt-in">
              <div><strong>{t('projectAgent.usageQuota.logsTitle', { name: names[scope] })}</strong>
                <p>{t('projectAgent.usageQuota.logsBeforePath')} <code>{scope === 'codex' ? '~/.codex/sessions' : '~/.claude/projects'}</code>{t('projectAgent.usageQuota.logsAfterPath')}</p>
                {saveFailed && <p role="status">{t('projectAgent.usageQuota.saveFailed')}</p>}
              </div>
              <button type="button" onClick={enableLog}>{t('projectAgent.usageQuota.enableLogs')}</button>
            </div>}
            {(read.error || stale || accounts.directoryFailed || interruptions.size > 0) && <p className="usage-quota-notice" role="status">{[
              stale ? t('projectAgent.usageQuota.stale') : read.error && t('projectAgent.usageQuota.unavailable'),
              accounts.directoryFailed && t('projectAgent.usageQuota.directoryFailed'),
              interruptions.size > 0 && t('projectAgent.usageQuota.interruptions', { count: interruptions.size }),
            ].filter(Boolean).join(' · ')}</p>}
          </div>
          <UsageActivityChart key={`${scope}/${period}/${logs.join(',')}`} i18n={i18n} locale={locale} metric={metric} onMetricChange={setMetric} days={daily}
            totals={totals} sources={sources} names={names} methodology={methodology}
            loading={localLoading} unavailable={localUnavailable} periodLabel={rangeLabel} />
        </main>
      </>;
    }}
  </Overlay>;
}
