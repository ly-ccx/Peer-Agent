import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import type { LlmProviderConfigView } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../../app/components/Overlay';
import { PeerIcon, type PeerIconName } from '../../ui/icons/PeerIcon';
import { readLocalUsageLogsOptIn, useLocalUsageLogsOptIn, writeLocalUsageLogsOptIn, type LocalUsageLog } from '../../settings/unifiedUsage';
import { UsageActivityChart, type UsageMetric } from './UsageActivityChart';
import { QuotaChannelGrid, QuotaOfflinePanel } from './QuotaChannelCard';
import { QuotaChannelBrandIcon } from './QuotaChannelBrandIcon';
import { groupQuotaEntriesByChannel, presentQuotaChannel } from './groupQuotaEntriesByChannel';
import {
  activeDays, activitySources, activityTotals, currencyAmounts, formatCurrencyTotals, formatTokens,
  hasQuotaAlert, localLogOff, needsBudgetSetup, quotaItems, timestamp,
  type ActivitySource, type UsagePeriod,
} from './usageQuotaModel';
import { channelFailed, useUsageQuotaRead } from './useUsageQuotaRead';
import './usage-quota-modal.css';

const noProviders: readonly LlmProviderConfigView[] = [];
const periods = ['30d', '7d', 'daily'] as const;
const periodKeys = { '30d': 'projectAgent.usageQuota.days30', '7d': 'projectAgent.usageQuota.days7', daily: 'projectAgent.usageQuota.today' } as const;
const sourceIcons: Record<ActivitySource | 'overview', PeerIconName> = {
  overview: 'blocks', peer: 'usagePeer', codex: 'usageCodex', claude_code: 'usageClaude', antigravity: 'usageAntigravity',
};
const localLogPaths: Record<LocalUsageLog, string> = {
  codex: '~/.codex/sessions',
  claude_code: '~/.claude/projects',
  antigravity: '~/.gemini/antigravity-cli/brain',
};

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
  const [selection, setSelection] = useState('overview');
  const [metric, setMetric] = useState<UsageMetric>('cost');
  const [saveFailed, setSaveFailed] = useState(false);
  const [clock, setClock] = useState(() => Date.now());
  const goToSettings = useRef(false);
  const logs = useLocalUsageLogsOptIn();
  const { read, accounts, refresh, retry, invalidate } = useUsageQuotaRead(period, logs, providers);
  const t = i18n.t;
  const locale = isZh ? 'zh-CN' : 'en-US';
  const names: Record<ActivitySource | 'overview', string> = {
    overview: t('projectAgent.usageQuota.overview'), peer: t('projectAgent.usageQuota.peer'),
    codex: 'Codex', claude_code: 'Claude Code', antigravity: 'Antigravity',
  };
  const titles: Record<ActivitySource, string> = {
    peer: t('projectAgent.usageQuota.peerTitle'),
    codex: t('projectAgent.usageQuota.cliTitle', { name: 'Codex CLI' }),
    claude_code: t('projectAgent.usageQuota.cliTitle', { name: names.claude_code }),
    antigravity: t('projectAgent.usageQuota.cliTitle', { name: names.antigravity }),
  };
  const rangeLabel = t(periodKeys[period]);
  const snapshot = read.snapshot;
  const daily = activeDays(snapshot?.daily, period);
  const all = activityTotals(daily);
  const now = Math.max(clock, Date.now());
  const items = quotaItems(accounts.channels, now);
  const projection = groupQuotaEntriesByChannel(accounts.channels, {
    now,
    loading: Boolean((read.loading || accounts.loading) && accounts.channels.length === 0 && !snapshot),
    refreshFailed: Boolean(read.error && !snapshot && accounts.channels.length === 0),
    runtimeSnapshot: snapshot,
    suppressRuntimeCodex: providers.some(provider => provider.authMethod === 'oauth_chatgpt'),
  });
  const cards = projection.cards;
  const activeCards = cards.filter(card => card.freshness !== 'unavailable');
  const offlineCards = cards.filter(card => card.freshness === 'unavailable');
  const runtimeCount = activeCards.filter(card => card.sourceKind === 'runtime').length;
  const selectedCard = selection.startsWith('channel:')
    ? cards.find(card => selection === `channel:${card.id}`) : undefined;
  const selectedEngine = activitySources.find(source => selection === `engine:${source}`);
  useEffect(() => {
    if (!selection.startsWith('channel:')) return;
    if (read.loading || accounts.loading) return;
    if (!cards.some(card => selection === `channel:${card.id}`)) setSelection('overview');
  }, [accounts.loading, cards, read.loading, selection]);
  const hasUpcomingReset = items.some(item => item.kind === 'window' && timestamp(item.reset) > now)
    || cards.some(card => card.subItems.some(item => item.kind === 'window' && timestamp(item.resetAt) > now));
  useEffect(() => {
    if (!hasUpcomingReset) return undefined;
    const timer = window.setInterval(() => setClock(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, [hasUpcomingReset]);
  const overviewSources = activitySources.filter(source => source === 'peer' || logs.includes(source) || daily.some(day => day.bySource[source]));
  const sources = selectedCard?.activitySource
    ? [selectedCard.activitySource]
    : selectedEngine
      ? [selectedEngine]
      : selectedCard
        ? []
        : overviewSources;
  const totals = sources.length === 0 ? activityTotals([]) : sources.length === 1 ? activityTotals(daily, sources[0]) : all;
  const failures = accounts.outcomes.filter(channelFailed);
  const alert = hasQuotaAlert(snapshot, accounts.channels, items)
    || activeCards.some(card => card.tone === 'danger' || card.tone === 'warn');
  const loading = Boolean(read.loading || accounts.loading);
  const budgetNeeded = activeCards.length === 0
    && needsBudgetSetup(items, accounts.loading, accounts.directoryFailed === true || failures.length > 0);
  const covered = new Set<ActivitySource>(cards.flatMap(card => card.activitySource ? [card.activitySource] : []));
  const extraEngines = activitySources.filter(source => !covered.has(source) && (source !== 'peer' || budgetNeeded));
  const showBudgetSetup = budgetNeeded && (selection === 'overview' || selectedEngine === 'peer');
  const showCacheLine = selectedEngine === 'peer' && totals.cacheHitRate !== undefined;
  const logScope = selectedEngine ?? selectedCard?.activitySource;
  const offLog = logScope && localLogOff(logScope, logs) ? logScope : undefined;
  useEffect(() => {
    if (alert || !loading) onAlertChange(alert);
  }, [alert, loading, onAlertChange]);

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
  const refreshControl = useRef<HTMLButtonElement>(null);
  const failureSummary = useRef<HTMLElement>(null);
  const retryFocus = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (retryFocus.current && !failures.some(outcome => outcome.groupId === retryFocus.current)) {
      retryFocus.current = null;
      if (document.activeElement === document.body) (failureSummary.current ?? refreshControl.current)?.focus();
    }
  });
  const chartSources: ActivitySource[] = selectedCard && !selectedCard.activitySource ? [] : sources;
  const localLoading = chartSources.length > 0 && Boolean(read.loading && !snapshot);
  const relevantLocal = observations.filter(observation => chartSources.includes(observation.source ?? 'peer'));
  const localUnavailable = chartSources.length > 0 && !read.loading && Boolean(
    read.error && !snapshot || snapshot && (!snapshot.daily
      || relevantLocal.length > 0 && relevantLocal.every(layer => layer.status === 'unavailable')),
  );
  const enableLog = () => {
    if (offLog) {
      setSaveFailed(!writeLocalUsageLogsOptIn([...readLocalUsageLogsOptIn(), offLog]));
    }
  };
  const title = selectedCard
    ? selectedCard.name
    : selectedEngine
      ? titles[selectedEngine]
      : t('projectAgent.usageQuota.channelOverview');
  const hint = selectedCard
    ? t('projectAgent.usageQuota.drillHint')
    : selectedEngine
      ? undefined
      : t('projectAgent.usageQuota.channelHint', {
        count: activeCards.length,
        engines: runtimeCount > 0
          ? (isZh ? `（含 ${runtimeCount} 个本机引擎）` : ` (${runtimeCount} local engines)`)
          : (isZh ? ' ' : ''),
      });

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
      return <>
        <aside className="usage-quota-nav">
          <div className="usage-quota-nav-head">
            <h2 tabIndex={-1} data-overlay-autofocus>{t('projectAgent.usageQuota.title')}</h2>
            <div className="usage-quota-period">
              <select aria-label={t('projectAgent.usageQuota.period')} value={period} onChange={event => {
                const next = periods.find(value => value === event.currentTarget.value);
                if (next) setPeriod(next);
              }}>{periods.map(value => <option key={value} value={value}>{t(periodKeys[value])}</option>)}</select>
              <PeerIcon name="chevronDown" size={12} />
            </div>
            <button className="usage-quota-nav-row" type="button" aria-pressed={selection === 'overview'} onClick={() => setSelection('overview')}>
              <span className="usage-quota-nav-icon" data-series="overview"><PeerIcon name={sourceIcons.overview} size={16} /></span>
              <span className="usage-quota-nav-meta"><strong>{names.overview}</strong></span>
            </button>
          </div>
          <nav className="usage-quota-nav-list" aria-label={t('projectAgent.usageQuota.channelSection')}>
            <p>{t('projectAgent.usageQuota.channelSection')}</p>
            {activeCards.map(card => {
              const view = presentQuotaChannel(card, t, locale, now, false);
              return <button key={card.id} className="usage-quota-nav-row" type="button" data-tone={card.tone}
                data-channel-id={card.channelId} data-source-kind={card.sourceKind}
                aria-pressed={selection === `channel:${card.id}`} onClick={() => setSelection(`channel:${card.id}`)}
                title={[card.name, view.navSummary, view.metricText].filter(Boolean).join(' · ')}>
                <QuotaChannelBrandIcon channelId={card.channelId} providerName={card.name} size="nav" />
                <span className="usage-quota-nav-meta">
                  <strong>{card.name}{card.planTier ? <span className="quota-plan-tier"> · {card.planTier}</span> : null}</strong>
                  <small>{view.navSummary}</small>
                </span>
                <span className="usage-quota-nav-value" data-tone={card.tone}>{view.metricText}</span>
              </button>;
            })}
            {offlineCards.length > 0 && <p>{t('projectAgent.usageQuota.localEngines')}</p>}
            {offlineCards.map(card => {
              const view = presentQuotaChannel(card, t, locale, now, false);
              return <button key={card.id} className="usage-quota-nav-row" type="button" data-tone={card.tone}
                data-channel-id={card.channelId} data-freshness={card.freshness}
                aria-pressed={selection === `channel:${card.id}`} onClick={() => setSelection(`channel:${card.id}`)}
                title={[card.name, view.navSummary].filter(Boolean).join(' · ')}>
                <QuotaChannelBrandIcon channelId={card.channelId} providerName={card.name} size="nav" />
                <span className="usage-quota-nav-meta">
                  <strong>{card.name}</strong>
                  <small>{view.navSummary}</small>
                </span>
              </button>;
            })}
            {extraEngines.map(source => <button key={source} className="usage-quota-nav-row" type="button"
              aria-pressed={selection === `engine:${source}`} onClick={() => setSelection(`engine:${source}`)}>
              <span className="usage-quota-nav-icon" data-series={source}><PeerIcon name={sourceIcons[source]} size={16} /></span>
              <span className="usage-quota-nav-meta"><strong>{names[source]}</strong>
                {localLogOff(source, logs) && <small>{t('projectAgent.usageQuota.logsOff')}</small>}
              </span>
            </button>)}
          </nav>
          <div className="usage-quota-total">
            <span className="usage-quota-total-label">{t('projectAgent.usageQuota.total', { period: rangeLabel })}</span>
            <strong className="usage-quota-total-primary">{primaryCost ?? '—'}</strong>
            {secondaryCost && <span className="usage-quota-total-sub">{secondaryCost}</span>}
            {snapshot?.daily && <span className="usage-quota-total-meta">{t('projectAgent.usageQuota.totalsNote', {
              tokens: formatTokens(all.tokens, 'en-US'), sessions: all.sessions.toLocaleString(locale),
            })}</span>}
            <button className="usage-quota-settings" type="button" onClick={openSettings}>
              {t('projectAgent.usageQuota.settings')}<PeerIcon name="arrowRight" size={12} />
            </button>
          </div>
        </aside>
        <main className="usage-quota-content">
          <header className="usage-quota-header">
            <div className="usage-quota-heading">
              <h3>{title}</h3>
              {hint && <p className="usage-quota-head-hint">{hint}</p>}
            </div>
            {selection !== 'overview' && <button className="usage-quota-refresh" type="button" onClick={() => setSelection('overview')}>
              <PeerIcon name="chevronLeft" size={12} />{t('projectAgent.usageQuota.backOverview')}
            </button>}
            {refreshButton}
            <button className="pa-overlay-close" type="button" aria-label={t('projectAgent.usageQuota.close')} title={t('projectAgent.usageQuota.close')} onClick={requestClose}>
              <PeerIcon name="close" size={14} />
            </button>
          </header>
          <div className="usage-quota-upper">
            {activeCards.length > 0 && (selection === 'overview' || (selectedCard && selectedCard.freshness !== 'unavailable')) && <QuotaChannelGrid
              cards={activeCards} expandedId={selectedCard?.freshness === 'unavailable' ? undefined : selectedCard?.id}
              onSelect={id => setSelection(`channel:${id}`)} t={t} locale={locale} />}
            {selectedCard?.freshness === 'unavailable' && <QuotaOfflinePanel
              card={selectedCard}
              summary={presentQuotaChannel(selectedCard, t, locale, now, true).summary}
              loading={loading}
              onRetry={refresh}
              t={t}
            />}
            {projection.state === 'loading' && cards.length === 0 && <p className="usage-quota-notice" role="status">{t('projectAgent.usageQuota.loadingQuotas')}</p>}
            {projection.state === 'empty' && !loading && failures.length === 0 && <p className="usage-quota-notice" role="status">{t('projectAgent.usageQuota.emptyQuotas')}</p>}
            {projection.state === 'refresh_failed' && cards.length === 0 && <p className="usage-quota-notice" role="status">{t('projectAgent.usageQuota.stale')}</p>}
            {showCacheLine && <p className="usage-quota-notice"><span>{t('projectAgent.usageQuota.cacheRate')}</span> <strong>{Math.round(totals.cacheHitRate!)}%</strong></p>}
            {showBudgetSetup && <button className="usage-quota-settings" type="button" onClick={openSettings}>
              {t('projectAgent.usageQuota.setBudget')}<PeerIcon name="arrowRight" size={12} />
            </button>}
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
            {offLog && <div className="usage-quota-opt-in">
              <div><strong>{t('projectAgent.usageQuota.logsTitle', { name: names[offLog] })}</strong>
                <p>{t('projectAgent.usageQuota.logsBeforePath')} <code>{localLogPaths[offLog]}</code>{t('projectAgent.usageQuota.logsAfterPath')}</p>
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
          {selectedCard && !selectedCard.activitySource
            ? <div className="usage-quota-ledger-empty" role="status">
              <PeerIcon name="usageChart" size={16} />
              <strong>{t('projectAgent.usageQuota.noChannelLedger')}</strong>
              <p>{t('projectAgent.usageQuota.noChannelLedgerHint')}</p>
            </div>
            : <UsageActivityChart key={`${selection}/${period}/${logs.join(',')}`} i18n={i18n} locale={locale} metric={metric} onMetricChange={setMetric} days={daily}
              totals={totals} sources={chartSources} names={names} methodology={methodology}
              loading={localLoading} unavailable={localUnavailable} periodLabel={rangeLabel} />}
        </main>
      </>;
    }}
  </Overlay>;
}
