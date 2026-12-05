import { useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { UsageDailyBucket } from '@peer-agent/protocol';
import { activityTotals, formatMoney, formatTokens, type ActivitySource, type ActivityTotals } from './usageQuotaModel';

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
  readonly period: string;
};

export function UsageActivityChart({ i18n, locale, days, totals, sources, names, period, metric, onMetricChange }: Props) {
  const [highlight, setHighlight] = useState<ActivitySource | null>(null);
  const [hovered, setHovered] = useState<number | null>(null);
  const [focused, setFocused] = useState<number | null>(null);
  const [tabStop, setTabStop] = useState(0);
  const t = i18n.t;
  const cost = metric === 'cost';
  const amount = (day: UsageDailyBucket, source: ActivitySource) => cost
    ? day.bySource[source]?.estimatedCostUsd ?? 0 : day.bySource[source]?.totalTokens ?? 0;
  const largest = Math.max(0, ...days.map(day => sources.reduce((sum, source) => sum + amount(day, source), 0)));
  const scale = largest > 0 ? 10 ** Math.floor(Math.log10(largest)) : 1;
  const peak = largest > 0 ? Math.ceil(largest * 1.12 / scale) * scale : 1;
  const formatValue = (value: number) => cost ? formatMoney(value, 'USD', locale) : formatTokens(value, 'en-US');
  const sessionLabel = (sessions: number) => t('projectAgent.usageQuota.sessions', { count: sessions.toLocaleString(locale) });
  const dates = new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric', timeZone: 'UTC' });
  const dateLabel = (day: UsageDailyBucket) => dates.format(new Date(`${day.date}T00:00:00Z`));
  const valueLabel = (value: ActivityTotals) => {
    if (!cost) return formatTokens(value.tokens, 'en-US');
    if (value.costUsd != null) return formatMoney(value.costUsd, 'USD', locale);
    return value.observations ? t('projectAgent.usageQuota.unknownPrice') : '—';
  };
  const current = hovered ?? focused;
  const day = current == null ? undefined : days[current];
  const daySources = day ? sources.map(source => ({ source, totals: activityTotals([day], source) })) : [];
  const dayTotal = day && activityTotals([day], sources.length === 1 ? sources[0] : undefined);

  return <section className="usage-quota-activity" aria-label={t('projectAgent.usageQuota.activity')}>
    <div className="usage-quota-chart-head">
      <div className="usage-quota-chart-headline">
        <strong>{totals.observations ? valueLabel(totals) : '—'}</strong>
        <span>{sessionLabel(totals.sessions)} · {period}</span>
        {cost && totals.missingPrices > 0 && <small>{t('projectAgent.usageQuota.unpriced')}</small>}
      </div>
      <div className="usage-quota-metric" role="group" aria-label={t('projectAgent.usageQuota.metric')}>
        <button type="button" aria-pressed={cost} onClick={() => onMetricChange('cost')}>{t('projectAgent.usageQuota.cost')}</button>
        <button type="button" aria-pressed={!cost} onClick={() => onMetricChange('tokens')}>Tokens</button>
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
        {(!totals.observations || (cost && totals.costUsd == null)) && <p className="usage-quota-plot-empty">
          {t(cost && totals.observations ? 'projectAgent.usageQuota.noDailyCost' : 'projectAgent.usageQuota.noActivity')}
        </p>}
        <div className="usage-quota-bars" data-length={days.length}>
          {sources.length > 0 && days.map((value, index) => {
            const total = activityTotals([value], sources.length === 1 ? sources[0] : undefined);
            return <button
              key={value.date}
              type="button"
              className="usage-quota-day"
              aria-label={`${dateLabel(value)} · ${sessionLabel(total.sessions)} · ${valueLabel(total)}`}
              aria-describedby={current === index ? 'usage-quota-day-tooltip' : undefined}
              data-focus={current === index}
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
              {sources.map(source => {
                const height = amount(value, source) / peak * 96;
                return height > 0 && <span key={source} aria-hidden="true" data-series={source}
                  data-dim={highlight !== null && highlight !== source} style={{ height: `${height}%` }} />;
              })}
            </button>;
          })}
        </div>
        {sources.length > 0 && <div className="usage-quota-x-axis" data-length={days.length} aria-hidden="true">
          {days.map((value, index) => {
            if (days.length > 7 && index !== 0 && index !== Math.floor(days.length / 2) && index !== days.length - 1) return null;
            return <span key={value.date}>{dateLabel(value)}</span>;
          })}
        </div>}
        {day && dayTotal && current != null && <div
          id="usage-quota-day-tooltip"
          className="usage-quota-tooltip"
          role="tooltip"
          style={{ left: `clamp(0px, ${(current + 0.5) / days.length * 100}% - 93px, 100% - min(186px, 100%))` }}
        >
          <strong>{dateLabel(day)} · {sessionLabel(dayTotal.sessions)}</strong>
          {daySources.map(row => <div key={row.source} className="usage-quota-tooltip-row" data-series={row.source}>
            <span><i aria-hidden="true" />{names[row.source]}</span><span>{valueLabel(row.totals)}</span>
          </div>)}
          <div className="usage-quota-tooltip-total"><span>{t('projectAgent.usageQuota.dayTotal')}</span><span>{valueLabel(dayTotal)}</span></div>
          {cost && dayTotal.missingPrices > 0 && <small>{t('projectAgent.usageQuota.unpriced')}</small>}
        </div>}
      </div>
    </div>
  </section>;
}
