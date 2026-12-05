import { useEffect, useRef, useState, type RefObject } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../../app/components/Overlay';
import { PeerIcon, type PeerIconName } from '../../ui/icons/PeerIcon';
import { readLocalUsageLogsOptIn, useLocalUsageLogsOptIn, writeLocalUsageLogsOptIn } from '../../settings/unifiedUsage';
import { UsageActivityChart, type UsageMetric } from './UsageActivityChart';
import {
  activeDays, activitySources, activityTotals, balanceTotals, formatCurrencyTotals, formatMoney, formatTokens,
  hasQuotaAlert, localLogOff, quotaItems, quotaTone, timestamp,
  type QuotaItem, type UsagePeriod, type UsageScope,
} from './usageQuotaModel';
import { useUsageQuotaRead } from './useUsageQuotaRead';
import './usage-quota-modal.css';

const periods = ['30d', '7d', 'daily'] as const;
const periodKeys = { '30d': 'projectAgent.usageQuota.days30', '7d': 'projectAgent.usageQuota.days7', daily: 'projectAgent.usageQuota.today' } as const;
const sourceIcons: Record<UsageScope, PeerIconName> = {
  overview: 'blocks', peer: 'usagePeer', codex: 'usageCodex', claude_code: 'usageClaude', vendor: 'usageVendor',
};

function resetLabel(reset: string | undefined): string {
  const remaining = Math.ceil((timestamp(reset) - Date.now()) / 60_000);
  if (!Number.isFinite(remaining) || remaining <= 0) return '';
  const days = Math.floor(remaining / 1440);
  const hours = Math.floor(remaining / 60) % 24;
  return days > 0 ? `${days}d ${hours}h` : hours > 0 ? `${hours}h ${remaining % 60}m` : `${remaining}m`;
}

function windowName(name: string | undefined, t: I18nRuntime['t']): string {
  if (name === 'primary_window' || name === '5h') return t('projectAgent.usageQuota.fiveHours');
  if (name === 'secondary_window' || name === 'weekly') return t('projectAgent.usageQuota.weekly');
  if (name === 'session') return t('projectAgent.usageQuota.session');
  return name ?? t('projectAgent.usageQuota.window');
}

function QuotaRow({ item, t, locale, name }: {
  item: QuotaItem;
  t: I18nRuntime['t'];
  locale: string;
  name: string;
}) {
  const tone = quotaTone(item.remaining);
  const percent = item.remaining == null ? undefined : Math.round(item.remaining);
  const circumference = 114.35;
  const money = (amount: number | undefined) => amount === undefined ? '—' : formatMoney(amount, item.currency, locale);
  const currency = item.currency ?? t('projectAgent.usageQuota.currencyUnknown');
  const isWindow = item.kind === 'window';
  const isBudget = item.kind === 'budget';
  const reset = isWindow ? resetLabel(item.reset) : '';
  let title: string;
  let status: string;
  let detail: string;
  if (isWindow) {
    title = `${name} · ${windowName(item.name, t)}`;
    status = t(tone === 'danger' ? 'projectAgent.usageQuota.low' : tone === 'warn' ? 'projectAgent.usageQuota.fast'
      : tone === 'muted' ? 'projectAgent.usageQuota.window' : (item.remaining ?? 0) >= 85 ? 'projectAgent.usageQuota.available' : 'projectAgent.usageQuota.steady');
    detail = [reset, item.metadata].filter(Boolean).join(' · ');
  } else if (isBudget) {
    title = `${item.channel} · ${t('projectAgent.usageQuota.budget')}`;
    status = percent === undefined ? t('projectAgent.usageQuota.budget') : percent >= 50
      ? t('projectAgent.usageQuota.budgetAvailable') : t('projectAgent.usageQuota.budgetUsed', { percent: 100 - percent });
    detail = `${money(item.amount)} / ${money(item.limit)}`;
    if (item.partial) detail += ` · ${t('projectAgent.usageQuota.partial')}`;
  } else {
    title = `${item.channel} · ${t(item.kind === 'balance' ? 'projectAgent.usageQuota.balance' : 'projectAgent.usageQuota.spend')} · ${currency}`;
    status = money(item.amount);
    detail = item.metadata === 'total' ? t('projectAgent.usageQuota.lifetimeSpend') : item.metadata ?? '';
  }
  const observed = timestamp(item.observedAt);
  const titleText = [title, status, detail, Number.isFinite(observed) ? new Date(observed).toLocaleString(locale) : '']
    .filter(Boolean).join(' · ');

  return <div className="usage-quota-item" data-tone={tone} title={titleText}>
    <div className="usage-quota-ring" aria-hidden={percent === undefined || undefined}>
      {percent === undefined ? <PeerIcon name={sourceIcons[item.scope]} size={20} data-series={item.scope} /> : <>
        <svg viewBox="0 0 44 44" aria-hidden="true">
          <circle className="usage-quota-ring-track" cx="22" cy="22" r="18.2" />
          {percent > 0 && <circle className="usage-quota-ring-arc" cx="22" cy="22" r="18.2"
            strokeDasharray={circumference} strokeDashoffset={circumference * (1 - item.remaining! / 100)} />}
        </svg>
        <span>{percent}%</span>
      </>}
    </div>
    <div className="usage-quota-item-info">
      <div className="usage-quota-item-title">
        {percent !== undefined && <PeerIcon name={sourceIcons[item.scope]} size={14} data-series={item.scope} />}
        <span>{title}</span>
      </div>
      <div className="usage-quota-item-status">
        <i aria-hidden="true" /><strong>{status}</strong>
        {detail && <span>· {reset && <PeerIcon name="refresh" size={10} />} {detail}</span>}
      </div>
    </div>
  </div>;
}

export function UsageQuotaModal({ i18n, isZh, trigger, onClose, onAlertChange, onOpenUsageSettings }: {
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly trigger: RefObject<HTMLButtonElement | null>;
  readonly onClose: () => void;
  readonly onAlertChange: (alert: boolean) => void;
  readonly onOpenUsageSettings: (trigger?: HTMLButtonElement) => void;
}) {
  const [period, setPeriod] = useState<UsagePeriod>('30d');
  const [scope, setScope] = useState<UsageScope>('overview');
  const [metric, setMetric] = useState<UsageMetric>('tokens');
  const [saveFailed, setSaveFailed] = useState(false);
  const goToSettings = useRef(false);
  const logs = useLocalUsageLogsOptIn();
  const { read, accounts, refresh, invalidate } = useUsageQuotaRead(period, scope, logs);
  const t = i18n.t;
  const locale = isZh ? 'zh-CN' : 'en-US';
  // A stable K/M/B display keeps the axes aligned between locales.
  const tokens = (value: number) => formatTokens(value, 'en-US');
  const money = (value: number, currency = 'USD') => formatMoney(value, currency, locale);
  const names = { overview: t('projectAgent.usageQuota.overview'), peer: t('projectAgent.usageQuota.peer'),
    codex: 'Codex', claude_code: 'Claude Code', vendor: t('projectAgent.usageQuota.vendor') };
  const titles = { overview: names.overview, peer: t('projectAgent.usageQuota.peerTitle'), vendor: t('projectAgent.usageQuota.vendorTitle'),
    codex: t('projectAgent.usageQuota.cliTitle', { name: names.codex }), claude_code: t('projectAgent.usageQuota.cliTitle', { name: names.claude_code }) };
  const rangeLabel = t(periodKeys[period]);
  const daily = activeDays(read.snapshot?.daily, period);
  const all = activityTotals(daily);
  const sources = scope === 'overview' ? activitySources.filter(source => source === 'peer' || logs.includes(source))
    : scope === 'vendor' ? [] : [scope];
  const totals = scope === 'overview' ? all : activityTotals(scope === 'vendor' ? [] : daily, sources[0]);
  const items = quotaItems(accounts.channels);
  const visibleItems = items.filter(item => scope === 'overview' || scope === item.scope
    || (scope === 'vendor' && item.kind === 'budget'));
  const balances = balanceTotals(items);
  const balanceLabel = [...balances].map(([currency, value]) => money(value, currency)).join(' + ');
  const hasVendor = items.some(item => item.scope === 'vendor' || item.kind === 'budget') || scope === 'vendor';
  const alert = hasQuotaAlert(read.snapshot, accounts.channels, items);
  const loading = Boolean(read.loading || accounts.loading);
  useEffect(() => {
    if (alert || !loading) onAlertChange(alert);
  }, [alert, loading, onAlertChange]);

  const navRow = (key: UsageScope) => {
    const rowTotals = activityTotals(daily, key === 'peer' || key === 'codex' || key === 'claude_code' ? key : undefined);
    const noLog = localLogOff(key, logs);
    const matching = items.filter(item => item.scope === key);
    const minima = matching.flatMap(item => item.remaining == null ? [] : [item.remaining]);
    const remaining = minima.length === 0 ? undefined : Math.min(...minima);
    const cli = key === 'codex' || key === 'claude_code';
    const api = formatCurrencyTotals(rowTotals.apiActual, locale);
    const equivalent = formatCurrencyTotals(rowTotals.subscriptionEquivalent, locale);
    const detail = noLog ? t('projectAgent.usageQuota.logsOff')
      : key === 'vendor' ? t('projectAgent.usageQuota.balance')
        : cli && equivalent ? `≈ ${equivalent} · ${t('projectAgent.usageQuota.subscriptionEquivalent')}`
          : api || (rowTotals.observations ? `${tokens(rowTotals.tokens)} Tokens` : '—');
    const summary = remaining !== undefined ? `${Math.round(remaining)}%`
      : key === 'vendor' ? balanceLabel
        : noLog ? t('projectAgent.usageQuota.disabled') : '';
    const detailTitle = cli && equivalent ? `${detail} · ${t('projectAgent.usageQuota.subscriptionNote')}` : detail;
    return <button key={key} className="usage-quota-nav-row" type="button" aria-pressed={scope === key}
      onClick={() => setScope(key)} title={key === 'overview' ? names[key] : `${names[key]} · ${detailTitle}${summary ? ` · ${summary}` : ''}`}>
      <PeerIcon name={sourceIcons[key]} size={14} data-series={key} />
      <span className="usage-quota-nav-meta">
        <span className="usage-quota-nav-title">
          <strong>{names[key]}</strong>
          {key !== 'overview' && summary && <span className="usage-quota-nav-value" data-tone={quotaTone(remaining)}>{summary}</span>}
        </span>
        {key !== 'overview' && <small>{detail}</small>}
      </span>
    </button>;
  };

  const snapshot = read.snapshot;
  const apiTotal = formatCurrencyTotals(all.apiActual, locale);
  const subscriptionTotal = formatCurrencyTotals(all.subscriptionEquivalent, locale);
  const observations = (snapshot ? [snapshot.l1, ...snapshot.l2.map(item => item.observation)] : []);
  const damaged = observations.reduce((sum, item) => sum + (item.coverage?.damagedLines ?? 0), 0);
  const partial = observations.some(item => item.status === 'partial' || item.status === 'unavailable');
  const stale = read.stale || (snapshot && Date.now() - timestamp(snapshot.observedAt) > 5 * 60_000);
  const syncLabel = loading ? t('projectAgent.usageQuota.refreshing') : stale ? t('projectAgent.usageQuota.stale')
    : snapshot && Date.now() - timestamp(snapshot.observedAt) < 60_000 ? t('projectAgent.usageQuota.fresh')
      : snapshot ? t('projectAgent.usageQuota.updatedAt', { time: new Date(snapshot.observedAt).toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' }) }) : '';
  const interruptions = new Set([...(snapshot?.interruptions ?? []), ...accounts.channels.flatMap(channel => channel.snapshot.interruptions)]
    .map(item => item.runtimeIdentity.attemptId));
  const logDisabled = localLogOff(scope, logs);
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
    {({ requestClose }) => <>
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
          {hasVendor && navRow('vendor')}
        </nav>
        <div className="usage-quota-total">
          <span>{t('projectAgent.usageQuota.total', { period: rangeLabel })}</span>
          {apiTotal && <span>{t('projectAgent.usageQuota.apiActual')}</span>}
          <strong>{apiTotal || (all.observations ? `${tokens(all.tokens)} Tokens` : '—')}</strong>
          {subscriptionTotal && <span>{t('projectAgent.usageQuota.subscriptionTotal', { amount: subscriptionTotal })}</span>}
          {daily.length > 0 && <span>{t('projectAgent.usageQuota.totalsNote', { tokens: tokens(all.tokens), sessions: all.sessions.toLocaleString(locale) })}</span>}
          {all.missingPrices > 0 && <span>{t('projectAgent.usageQuota.unpriced', { count: all.missingPrices })}</span>}
          {balanceLabel && <span className="usage-quota-balance-total">{t('projectAgent.usageQuota.balance')} · {balanceLabel}</span>}
          <button className="usage-quota-settings" type="button" onClick={() => {
            goToSettings.current = true;
            requestClose();
          }}><PeerIcon name="settings" size={12} />{t('projectAgent.usageQuota.settings')}<PeerIcon name="arrowRight" size={12} /></button>
        </div>
      </aside>
      <main className="usage-quota-content">
        <header className="usage-quota-header">
          <h3>{titles[scope]}</h3>
          <div className="usage-quota-sync">
            <span role="status" title={snapshot ? new Date(snapshot.observedAt).toLocaleString(locale) : undefined}>{syncLabel}</span>
            <button className="usage-quota-refresh" type="button" disabled={loading} onClick={refresh}>
              <PeerIcon name="refresh" size={12} />{t('projectAgent.usageQuota.refresh')}
            </button>
          </div>
          <button className="pa-overlay-close" type="button" aria-label={t('projectAgent.usageQuota.close')} title={t('projectAgent.usageQuota.close')} onClick={requestClose}>
            <PeerIcon name="close" size={14} />
          </button>
        </header>
        <div className="usage-quota-upper">
          {logDisabled && <div className="usage-quota-opt-in">
            <div><strong>{t('projectAgent.usageQuota.logsTitle', { name: names[scope] })}</strong>
              <p>{t('projectAgent.usageQuota.logsBeforePath')} <code>{scope === 'codex' ? '~/.codex/sessions' : '~/.claude/projects'}</code>{t('projectAgent.usageQuota.logsAfterPath')}</p>
              {saveFailed && <p role="status">{t('projectAgent.usageQuota.saveFailed')}</p>}
            </div>
            <button type="button" onClick={enableLog}>{t('projectAgent.usageQuota.enableLogs')}</button>
          </div>}
          {visibleItems.length > 0 && <div className="usage-quota-grid">
            {visibleItems.map(item => <QuotaRow key={item.id} item={item} t={t} locale={locale}
              name={item.scope === 'vendor' ? item.channel : names[item.scope]} />)}
          </div>}
          {!loading && !visibleItems.length && !logDisabled && <p>{t('projectAgent.usageQuota.quotaEmpty')}</p>}
          {read.error && !snapshot && <p role="status">{t('projectAgent.usageQuota.unavailable')}</p>}
          {logs.some(log => log === scope) && <p>{t('projectAgent.usageQuota.subscriptionNote')}</p>}
          {interruptions.size > 0 && <p className="usage-quota-interruptions" role="status">
            <i aria-hidden="true" />{t('projectAgent.usageQuota.interruptions', { count: interruptions.size })}
          </p>}
        </div>
        <hr className="usage-quota-divider" />
        <UsageActivityChart key={`${scope}/${period}/${logs.join(',')}`} i18n={i18n} locale={locale} metric={metric} onMetricChange={setMetric} days={daily}
          totals={totals} sources={sources} names={names} period={rangeLabel} />
        <footer className="usage-quota-provenance">
          <span>{[
            t('projectAgent.usageQuota.ledgerSource'),
            logs.length ? t('projectAgent.usageQuota.logsSource', { names: logs.map(log => names[log]).join(' / '), damaged }) : t('projectAgent.usageQuota.noLogsSource'),
            partial ? t('projectAgent.usageQuota.partial') : '',
            stale ? t('projectAgent.usageQuota.stale') : '',
            accounts.partial ? t('projectAgent.usageQuota.accountsPartial') : '',
            t(balances.size ? 'projectAgent.usageQuota.currencySeparate' : 'projectAgent.usageQuota.localOnly'),
          ].filter(Boolean).join(' · ')}</span>
          {snapshot?.catalogVersion && <span>{t('projectAgent.usageQuota.catalog', { version: snapshot.catalogVersion })}</span>}
        </footer>
      </main>
    </>}
  </Overlay>;
}
