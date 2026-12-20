import { useState, type CSSProperties } from 'react';
import type { UsageActivity, UsageCurrencyTotals } from '@peer-agent/protocol';
import { formatCurrencyTotals, formatTokens } from '../project-agent/usage/usageQuotaModel';

type Point = { period: string; tokens: number; api: UsageCurrencyTotals; reference: UsageCurrencyTotals };
type Series = { key: string; label: string; reference?: boolean; currency?: string; value: (point: Point) => number };

const add = (target: Record<string, number>, source: UsageCurrencyTotals) => {
  for (const [currency, amount] of Object.entries(source)) {
    if (amount !== undefined) target[currency] = (target[currency] ?? 0) + amount;
  }
};

function trendPoints(activity: UsageActivity, monthly: boolean): Point[] {
  const points = new Map<string, { period: string; tokens: number; api: Record<string, number>; reference: Record<string, number> }>();
  for (const row of activity.trend) {
    const period = monthly ? row.period.slice(0, 7) : row.period;
    const point = points.get(period) ?? { period, tokens: 0, api: {}, reference: {} };
    point.tokens += row.totalTokens;
    add(point.api, row.apiActualByCurrency ?? {});
    add(point.reference, row.subscriptionEquivalentByCurrency ?? {});
    points.set(period, point);
  }
  return [...points.values()];
}

function periodLabel(period: string, short: boolean) {
  if (period.includes('T')) return short ? period.slice(11, 16) : period.replace('T', ' ').replace(/:00([+-])/, ' $1');
  if (short) return period.slice(5).replace('-', '/');
  return period;
}

export function UsageTrend({ activity, all, zh, onDayDetails }: {
  activity: UsageActivity; all: boolean; zh: boolean;
  onDayDetails?: (day: string, trigger: HTMLButtonElement) => void;
}) {
  const [metric, setMetric] = useState<'cost' | 'tokens'>('cost');
  const [layout, setLayout] = useState<'bars' | 'heatmap'>('bars');
  const [selectedKey, setSelectedKey] = useState('');
  const [hoveredKey, setHoveredKey] = useState('');
  const canHeatmap = activity.interval === 'day';
  const heatmap = canHeatmap && layout === 'heatmap';
  const locale = zh ? 'zh-CN' : 'en-US';
  const points = trendPoints(activity, all && !heatmap);
  const selected = points.find(point => point.period === (hoveredKey || selectedKey)) ?? points.at(-1);
  const currencies = (key: 'api' | 'reference') => [...new Set(points.flatMap(point => Object.keys(point[key])))].sort();
  const series: Series[] = metric === 'tokens' ? [{ key: 'tokens', label: 'Token', value: point => point.tokens }]
    : (['api', 'reference'] as const).flatMap(basis => currencies(basis).map(currency => {
      const reference = basis === 'reference';
      const label = reference ? (zh ? '订阅参考' : 'Subscription reference') : (zh ? 'API 实付' : 'API spend');
      return { key: basis + currency, currency, label: `${label} ${currency}`, reference, value: (point: Point) => point[basis][currency] ?? 0 };
    }));
  // Compare independent currency series using independent scales.
  const maxima = series.map(entry => points.reduce((maximum, point) => Math.max(maximum, entry.value(point)), 0));
  const readout = (point: Point) => [
    periodLabel(point.period, false),
    formatCurrencyTotals(point.api, locale) && `${zh ? '实付' : 'API'} ${formatCurrencyTotals(point.api, locale)}`,
    formatCurrencyTotals(point.reference, locale) && `${zh ? '订阅参考' : 'Subscription reference'} ≈ ${formatCurrencyTotals(point.reference, locale)}`,
    `${point.tokens.toLocaleString(locale)} Token`,
  ].filter(Boolean).join(' · ');
  return <section className="usage-trend" aria-label={zh ? '用量趋势' : 'Usage trend'}>
    <header className="usage-section-bar">
      <h2>{zh ? '用量趋势' : 'Usage trend'} <small>{zh ? '选择时段查看精确分项' : 'Select a period to see exact amounts'}</small></h2>
      <div className="usage-trend-controls">
        <div className="usage-legend" title={metric === 'cost' && series.length > 1 ? (zh ? '各币种独立刻度' : 'Independent scales by currency') : undefined}>
          {series.map(entry => <span key={entry.key}><i data-reference={entry.reference || undefined} data-cny={entry.currency === 'CNY' || undefined} />{entry.label}</span>)}
        </div>
        <div className="usage-segment usage-segment-quiet" role="group" aria-label={zh ? '趋势单位' : 'Trend unit'}>
          <button type="button" aria-pressed={metric === 'cost'} onClick={() => setMetric('cost')}>{zh ? '按费用' : 'Cost'}</button>
          <button type="button" aria-pressed={metric === 'tokens'} onClick={() => setMetric('tokens')}>{zh ? '按 Token' : 'Tokens'}</button>
        </div>
        {canHeatmap && <div className="usage-segment usage-segment-quiet" role="group" aria-label={zh ? '图表类型' : 'Chart type'}>
          <button type="button" aria-pressed={!heatmap} onClick={() => setLayout('bars')}>{zh ? '柱图' : 'Bars'}</button>
          <button type="button" aria-pressed={heatmap} onClick={() => setLayout('heatmap')}>{zh ? '热力图' : 'Heatmap'}</button>
        </div>}
      </div>
    </header>
    {points.length ? <>
      <div className={heatmap ? 'usage-heatmap' : 'usage-bars'} style={{ '--usage-points': points.length } as CSSProperties} onMouseLeave={() => setHoveredKey('')}>
        {points.map((point, index) => <button key={point.period} type="button" aria-label={readout(point)}
          aria-pressed={selected?.period === point.period} onClick={() => setSelectedKey(point.period)}
          onFocus={() => setSelectedKey(point.period)} onMouseEnter={() => setHoveredKey(point.period)}>
          <span className="usage-bar-set" aria-hidden="true">{series.map((entry, index) => {
            const value = entry.value(point);
            const fraction = maxima[index] ? value / maxima[index] : 0;
            return <i key={entry.key} data-reference={entry.reference || undefined} data-cny={entry.currency === 'CNY' || undefined}
              style={{ '--usage-height': `${Math.round(fraction * 100)}%`, '--usage-intensity': 0.12 + fraction * .88 } as CSSProperties} />;
          })}</span>
          {!heatmap && <span className="usage-bar-label">{(points.length <= 10 || index % Math.ceil(points.length / 8) === 0 || selected?.period === point.period) && periodLabel(point.period, true)}</span>}
        </button>)}
      </div>
      <div className="usage-trend-readout" data-usage-readout><span>{selected ? readout(selected) : '—'}</span>
        {onDayDetails && selected && selected.period.length === 10 && <button type="button" className="usage-text-action"
          onClick={event => onDayDetails(selected.period, event.currentTarget)}>{zh ? '当日明细' : 'Day details'}</button>}
      </div>
    </> : <p className="usage-quiet">{activity.totals.observations ? formatTokens(activity.totals.totalTokens, 'en-US') : (zh ? '此范围内暂无使用记录' : 'No usage in this range')}</p>}
  </section>;
}
