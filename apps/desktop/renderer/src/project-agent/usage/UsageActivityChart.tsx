import { useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { UsageDailyBucket } from '@peer-agent/protocol';
import { Tooltip } from '../../app/components/Tooltip';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { activityTotals, currencyAmounts, formatCurrencyTotals, formatMoney, formatTokens, type ActivitySource, type ActivityTotals } from './usageQuotaModel';

const costFields = ['apiActualByCurrency', 'subscriptionEquivalentByCurrency'] as const;
type CostField = typeof costFields[number];

export type UsageMetric = 'cost' | 'tokens';
type Props = {
  readonly i18n: I18nRuntime;
  readonly locale: string;
  readonly metric: UsageMetric;
  readonly onMetricChange: (metric: UsageMetric) => void;
  readonly days: readonly UsageDailyBucket[];
  readonly totals: ActivityTotals;
  readonly sources: readonly ActivitySource[];
  readonly names: Readonly<Record<ActivitySource, string>>;
  readonly methodology: string;
  readonly loading: boolean;
  readonly unavailable: boolean;
  readonly periodLabel: string;
};

export function UsageActivityChart({ i18n, locale, days, totals, sources, names, methodology, metric, onMetricChange, loading, unavailable, periodLabel }: Props) {
  const [highlight, setHighlight] = useState<ActivitySource | null>(null);
  const [hovered, setHovered] = useState<number | null>(null);
  const [focused, setFocused] = useState<number | null>(null);
  const [tabStop, setTabStop] = useState(0);
  const [displayCurrency, setDisplayCurrency] = useState('USD');
  const t = i18n.t;
  const cost = metric === 'cost';
  const currencies = [...new Set([...Object.keys(totals.apiActual), ...Object.keys(totals.subscriptionEquivalent)])].sort();
  const currency = currencies.includes(displayCurrency) ? displayCurrency : currencies[0] ?? 'USD';
  const groups = costFields.filter(field => (field === 'apiActualByCurrency'
    ? totals.apiActual : totals.subscriptionEquivalent)[currency] !== undefined);
  const amount = (day: UsageDailyBucket, source: ActivitySource, field?: CostField) => {
    const row = day.bySource[source];
    if (!field) return row?.totalTokens ?? 0;
    if (row?.[field]) return row[field]?.[currency] ?? 0;
    const legacyField = source === 'peer' ? 'apiActualByCurrency' : 'subscriptionEquivalentByCurrency';
    return currency === 'USD' && field === legacyField ? row?.estimatedCostUsd ?? 0 : 0;
  };
  const stacks = cost ? groups : [undefined];
  const largest = Math.max(0, ...days.flatMap(day => stacks.map(field =>
    sources.reduce((sum, source) => sum + amount(day, source, field), 0))));
  const scale = largest > 0 ? 10 ** Math.floor(Math.log10(largest)) : 1;
  const peak = largest > 0 ? Math.ceil(largest * 1.12 / scale) * scale : 1;
  const formatValue = (value: number) => cost ? formatMoney(value, currency, locale) : formatTokens(value, 'en-US');
  const sessionLabel = (sessions: number) => t('projectAgent.usageQuota.sessions', { count: sessions.toLocaleString(locale) });
  const dates = new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric', timeZone: 'UTC' });
  const dayLabelFormat = new Intl.ListFormat(locale, { type: 'unit' });
  const dateLabel = (day: UsageDailyBucket) => dates.format(new Date(`${day.date}T00:00:00Z`));
  const valueLabel = (value: ActivityTotals) => {
    if (!cost) return value.tokens.toLocaleString(locale);
    const api = formatCurrencyTotals(value.apiActual, locale);
    const equivalent = formatCurrencyTotals(value.subscriptionEquivalent, locale);
    if (api || equivalent) return [api, equivalent && `≈ ${equivalent}`].filter(Boolean).join(' / ');
    return value.observations ? t('projectAgent.usageQuota.unknownPrice') : '—';
  };
  const current = hovered ?? focused;
  const day = current == null ? undefined : days[current];
  const daySources = day ? sources.map(source => ({ source, totals: activityTotals([day], source) })) : [];
  const dayTotal = day && activityTotals([day], sources.length === 1 ? sources[0] : undefined);
  const [primaryCost, ...extraCosts] = currencyAmounts(totals.apiActual, locale);
  const [primaryReference, ...extraReferences] = currencyAmounts(totals.subscriptionEquivalent, locale);
  const reference = [primaryReference, ...extraReferences].filter(Boolean).join(' · ');
  const heroValue = cost
    ? primaryCost ?? (primaryReference ? `≈ ${primaryReference}` : valueLabel(totals))
    : formatTokens(totals.tokens, 'en-US');
  const heroDetail = [
    cost && !primaryCost && primaryReference
      ? t('projectAgent.usageQuota.subscriptionEquivalent') : sessionLabel(totals.sessions),
    cost && extraCosts.length > 0 && `+ ${extraCosts.join(' · ')}`,
    cost && primaryCost && reference && t('projectAgent.usageQuota.subscriptionTotal', { amount: reference }),
    cost && !primaryCost && extraReferences.length > 0 && `≈ ${extraReferences.join(' · ')}`,
    !cost && totals.cacheHitRate !== undefined && t('projectAgent.usageQuota.cacheSummary', { percent: Math.round(totals.cacheHitRate) }),
  ].filter(Boolean).join(' · ');
  const readout = day ? [dateLabel(day), ...daySources.map(({ source, totals }) =>
    `${names[source]} ${valueLabel(totals)}`)].join(' · ') : t('projectAgent.usageQuota.inspectDay');

  return <section className="usage-quota-activity" aria-label={t('projectAgent.usageQuota.activity')}>
    <div className="usage-quota-chart-head">
      <div className="usage-quota-chart-headline">
        <strong>{totals.observations ? heroValue : '—'}</strong>
        {totals.observations > 0 && <span>{heroDetail}</span>}
      </div>
      <div className="usage-quota-chart-controls">
        <div className="usage-quota-metric" role="group" aria-label={t('projectAgent.usageQuota.metric')}>
          <button type="button" aria-pressed={cost} onClick={() => onMetricChange('cost')}>{t('projectAgent.usageQuota.cost')}</button>
          <button type="button" aria-pressed={!cost} onClick={() => onMetricChange('tokens')}>Tokens</button>
        </div>
        {cost && currencies.length > 1 && <div className="usage-quota-currency">
          <select aria-label={t('projectAgent.usageQuota.currency')} value={currency}
            onChange={event => setDisplayCurrency(event.currentTarget.value)}>
            {currencies.map(item => <option key={item} value={item}>{item}</option>)}
          </select>
          <PeerIcon name="chevronDown" size={10} />
        </div>}
      </div>
    </div>
    <div className="usage-quota-legend">
      <span>{t('projectAgent.usageQuota.activity')}</span>
      {sources.map(source => <button
        key={source}
        type="button"
        data-series={source}
        data-dim={highlight !== null && highlight !== source}
        aria-pressed={highlight === source}
        onClick={() => setHighlight(highlight === source ? null : source)}
      ><i aria-hidden="true" />{names[source]}</button>)}
    </div>
    <div className="usage-quota-chart">
      <div className="usage-quota-y-axis" aria-hidden="true">
        <span>{largest > 0 ? formatValue(peak) : '—'}</span>
        <span>{largest > 0 ? formatValue(peak / 2) : '—'}</span>
        <span>0</span>
      </div>
      <div className="usage-quota-plot">
        {sources.length > 0 && <div className="usage-quota-grid-lines" aria-hidden="true"><i /><i /><i /></div>}
        {(loading || unavailable || !totals.observations || (cost && currencies.length === 0)) && <p className="usage-quota-plot-empty" role="status">
          {loading ? t('projectAgent.usageQuota.readingActivity', { period: periodLabel }) : t(unavailable
            ? 'projectAgent.usageQuota.unavailable' : cost && totals.observations
              ? 'projectAgent.usageQuota.noDailyCost' : 'projectAgent.usageQuota.noActivity')}
        </p>}
        <div className="usage-quota-bars" data-length={days.length}>
          {sources.length > 0 && days.map((value, index) => {
            const total = activityTotals([value], sources.length === 1 ? sources[0] : undefined);
            return <button
              key={value.date}
              type="button"
              className="usage-quota-day"
              aria-label={dayLabelFormat.format([dateLabel(value), sessionLabel(total.sessions), valueLabel(total)])}
              aria-describedby={current === index ? 'usage-quota-day-tooltip' : undefined}
              data-focus={current === index}
              data-cost={cost || undefined}
              tabIndex={index === tabStop ? 0 : -1}
              onPointerEnter={() => setHovered(index)}
              onPointerLeave={() => setHovered(null)}
              onFocus={() => { setFocused(index); setTabStop(index); }}
              onBlur={() => setFocused(null)}
              onKeyDown={event => {
                if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
                event.preventDefault();
                const sibling = event.key === 'ArrowLeft'
                  ? event.currentTarget.previousElementSibling : event.currentTarget.nextElementSibling;
                if (sibling instanceof HTMLElement) sibling.focus();
              }}
            >
              {stacks.map(field => {
                const bars = sources.map(source => {
                  const height = amount(value, source, field) / peak * 96;
                  return height > 0 && <span key={source} aria-hidden="true" data-series={source}
                    data-dim={highlight !== null && highlight !== source} style={{ height: `${height}%` }} />;
                });
                return field ? <div key={field} className="usage-quota-cost-stack" data-cost-basis={field}>{bars}</div> : bars;
              })}
            </button>;
          })}
        </div>
        {sources.length > 0 && <div className="usage-quota-x-axis" data-length={days.length} aria-hidden="true">
          {days.map((value, index) => {
            if (index !== 0 && index !== Math.floor(days.length / 2) && index !== days.length - 1) return null;
            return <span key={value.date}>{dateLabel(value)}</span>;
          })}
        </div>}
        {day && dayTotal && current != null && <div
          id="usage-quota-day-tooltip"
          className="usage-quota-tooltip"
          role="tooltip"
          style={{ left: `clamp(0px, ${(current + 0.5) / days.length * 100}% - 113px, 100% - min(226px, 100%))` }}
        >
          <strong>{dateLabel(day)} · {sessionLabel(dayTotal.sessions)}</strong>
          {daySources.map(row => <div key={row.source} className="usage-quota-tooltip-row" data-series={row.source}>
            <span><i aria-hidden="true" />{names[row.source]}</span><span>{valueLabel(row.totals)}</span>
          </div>)}
          {cost ? <>
            <div className="usage-quota-tooltip-total"><span>{t('projectAgent.usageQuota.dayTotal')}</span></div>
            {([[dayTotal.apiActual, 'apiActual'], [dayTotal.subscriptionEquivalent, 'subscriptionEquivalent']] as const)
              .map(([totals, basis]) => {
                const text = formatCurrencyTotals(totals, locale);
                return text && <div className="usage-quota-tooltip-row" key={basis}>
                  <span>{t(`projectAgent.usageQuota.${basis}`)}</span>
                  <span>{basis === 'subscriptionEquivalent' ? `≈ ${text}` : text}</span>
                </div>;
              })}
          </> : <div className="usage-quota-tooltip-total"><span>{t('projectAgent.usageQuota.dayTotal')}</span><span>{valueLabel(dayTotal)}</span></div>}
        </div>}
      </div>
    </div>
    <footer className="usage-quota-chart-footer">
      {sources.length > 0 && totals.observations > 0 && <span className="usage-quota-readout" title={day ? readout : undefined}>{readout}</span>}
      <Tooltip content={methodology}>
        <span className="usage-quota-methodology" tabIndex={0}>
          <PeerIcon name="info" size={12} />{t('projectAgent.usageQuota.methodology')}
        </span>
      </Tooltip>
    </footer>
  </section>;
}
