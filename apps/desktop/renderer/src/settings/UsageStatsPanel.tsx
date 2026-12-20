import './usage-settings.css';
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LlmProviderConfigView, UnifiedUsageQuery, UnifiedUsageSnapshot, UsageActivityMetrics } from '@peer-agent/protocol';
import { Overlay } from '../app/components/Overlay';
import { Dropdown } from '../app/components/Dropdown';
import { useInteractionLayer } from '../app/hooks/useInteractionLayer';
import { QuotaChannelGrid, QuotaOfflinePanel } from '../project-agent/usage/QuotaChannelCard';
import { QuotaChannelBrandIcon } from '../project-agent/usage/QuotaChannelBrandIcon';
import { groupQuotaEntriesByChannel, presentQuotaChannel } from '../project-agent/usage/groupQuotaEntriesByChannel';
import { formatCurrencyTotals, formatTokens } from '../project-agent/usage/usageQuotaModel';
import { Switch } from '../ui/boolean-controls/Switch';
import { PeerIcon } from '../ui/icons';
import { UsageAttribution, UsageGroupTable, usageEngineLabel, usageEngines, type AttributionTab, type UsageEngine } from './UsageAttribution';
import { UsageDeadline, UsageReadStatus } from './UsageAccountLayers';
import { LOCAL_USAGE_LOGS, readLocalUsageLogsOptIn, usageReason, useLocalUsageLogsOptIn, useUnifiedUsage, writeLocalUsageLogsOptIn, type LocalUsageLog } from './unifiedUsage';
import { usageChannelRuntime, useUsageSettingsData } from './useUsageSettingsData';
import { UsageTrend } from './UsageTrend';

const periods = ['5h', 'daily', 'weekly', 'monthly', undefined] as const;
const localLogNames: Record<LocalUsageLog, string> = {
  codex: 'Codex',
  claude_code: 'Claude',
  antigravity: 'Antigravity',
};

function SummaryCell({ title, children }: { title: string; children: ReactNode }) {
  return <div className="usage-summary-cell"><h2>{title}</h2>{children}</div>;
}

function Overview({ totals, zh }: { totals?: UsageActivityMetrics; zh: boolean }) {
  const locale = zh ? 'zh-CN' : 'en-US';
  const money = formatCurrencyTotals(totals?.apiActualByCurrency, locale).split(' · ').filter(Boolean);
  const equivalent = formatCurrencyTotals(totals?.subscriptionEquivalentByCurrency, locale);
  const tokens = (count: number) => formatTokens(count, 'en-US');
  const known = totals && totals.observations > 0;
  const prompt = totals ? totals.inputTokens + totals.cacheReadTokens + totals.cacheWriteTokens : 0;
  return <section className="usage-summary" aria-label={zh ? '用量总览' : 'Usage overview'}>
    <SummaryCell title={zh ? 'API 实付花销' : 'API spend'}>
      <div className="usage-summary-value" data-usage-spend>{money.length ? money.map((amount, index) =>
        <span key={amount}>{index ? '+ ' : ''}{amount}</span>) : '—'}</div>
      {equivalent && <small>{zh ? '订阅折算参考' : 'Subscription reference'} <strong>≈ {equivalent}</strong></small>}
    </SummaryCell>
    <SummaryCell title={zh ? '总 Token 与缓存' : 'Total tokens & cache'}>
      <div className="usage-summary-value" data-usage-tokens>{known ? tokens(totals.totalTokens) : '—'}
        {known && prompt > 0 && <span className="usage-cache-hit">{zh ? '命中' : 'Hit'} {Math.round(totals.cacheReadTokens / prompt * 100)}%</span>}</div>
      {known && <small>{zh ? '输入' : 'Input'} {tokens(totals.inputTokens)} · {zh ? '输出' : 'Output'} {tokens(totals.outputTokens)}</small>}
    </SummaryCell>
    <SummaryCell title={zh ? '回合与会话' : 'Turns & sessions'}>
      <div className="usage-summary-value usage-turn-value">{known ? `${totals.turns.toLocaleString(locale)} ${zh ? '回合' : 'turns'}` : '—'}</div>
      {known && <small>{totals.sessions.toLocaleString(locale)} {zh ? '个会话' : 'sessions'} · {totals.providerRequestCount.toLocaleString(locale)}
        {totals.unknownRequestCounts > 0 && '+'} {zh ? '次请求' : 'requests'}</small>}
    </SummaryCell>
  </section>;
}

function Diagnostics({ snapshot, logs, zh, official }: {
  snapshot: UnifiedUsageSnapshot; logs: readonly LocalUsageLog[]; zh: boolean; official: ReturnType<typeof useUsageSettingsData>['official'];
}) {
  const [open, setOpen] = useState(false);
  const details = useId();
  const layers = [{ name: 'L1 · Peer', layer: snapshot.l1 },
    ...snapshot.l2.map(({ source, observation }) => ({ name: `L2 · ${usageEngineLabel(source, zh)}`, layer: observation }))];
  const logsSummary = LOCAL_USAGE_LOGS.map(source => {
    const status = snapshot.l2.find(item => item.source === source)?.observation.status;
    const label = localLogNames[source];
    return `${label} ${!logs.includes(source) ? (zh ? '未开启' : 'off')
      : status === 'observed' ? (zh ? '已读取' : 'read')
        : status === 'partial' ? (zh ? '部分读取' : 'partially read')
          : (zh ? '不可用' : 'unavailable')}`;
  }).join(' / ');
  const missing = snapshot.activity?.totals.missingPrices;
  return <footer className="usage-diagnostics">
    <div className="usage-diagnostics-line">
      <span>{snapshot.catalogVersion && <>{zh ? '定价目录' : 'Pricing catalog'} {snapshot.catalogVersion} (models.dev + genai-prices) · </>}
        {zh ? '本机日志' : 'Local logs'} {logsSummary}{Boolean(missing) && <> · {zh ? '缺价计数' : 'Unpriced count'} {missing}</>}</span>
      <button className="usage-ghost" type="button" aria-controls={details} aria-expanded={open} onClick={() => setOpen(value => !value)}>
        {zh ? '技术诊断' : 'Diagnostics'}<PeerIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      </button>
    </div>
    <div className="usage-diagnostics-grid" id={details} hidden={!open}>
      {open && <>
        {layers.map(({ name, layer }) => <div key={name}>
          <strong>{name} · {layer.status}</strong>
          {layer.missingReason && <p>{usageReason(layer.missingReason, zh)}</p>}
          {layer.coverage && <p>{layer.coverage.files} {zh ? '个文件' : 'files'} · {layer.coverage.scannedBytes} B · {zh ? '损坏行' : 'Damaged lines'} {layer.coverage.damagedLines} · {zh ? '跳过超长非用量行' : 'Oversized non-usage lines skipped'} {layer.coverage.oversizedNonUsageLines ?? 0} · {zh ? '缺口' : 'Gaps'} {layer.coverage.gaps}</p>}
          {layer.page && <p>{zh ? '去重后记录' : 'Deduplicated observations'} {layer.page.totals.observations ?? '—'} · {costInfo(layer.page.totals, zh)}</p>}
        </div>)}
        <div><strong>L3 · {zh ? '官方订阅窗口' : 'Official subscription'}</strong>
          <p>{official.map(item => `${item.provider.name} · ${item.snapshot.l3.status} · ${item.snapshot.l3.source ?? item.snapshot.l3.missingReason ?? '—'}`).join(' / ') || usageReason(snapshot.l3.missingReason, zh)}</p></div>
        <div><strong>L4 · {zh ? '渠道余额与预算' : 'Balances and budgets'}</strong>
          <p>{official.map(item => `${item.provider.name} · ${item.snapshot.l4.vendor?.status ?? item.snapshot.l4.status} · ${item.snapshot.l4.vendor?.missingReason ?? item.snapshot.l4.warning ?? '—'}`).join(' / ') || '—'}</p></div>
        <p>{zh ? 'API 花销包含按费率记录的估算。无法核实是否重叠的本机记录单列于引擎页。' : 'API spend includes recorded rate-based estimates. Local records with unverified overlap appear separately under Engines.'}</p>
      </>}
    </div>
  </footer>;
}

function costInfo(totals: NonNullable<UnifiedUsageSnapshot['l1']['page']>['totals'], zh: boolean) {
  const locale = zh ? 'zh-CN' : 'en-US';
  return [formatCurrencyTotals(totals.apiActualByCurrency, locale),
    formatCurrencyTotals(totals.subscriptionEquivalentByCurrency, locale),
    `${zh ? '缺价' : 'Unpriced'} ${totals.missingPrices ?? 0}`].filter(Boolean).join(' · ');
}

export function UsageStatsPanel({ i18n }: { readonly i18n: I18nRuntime }) {
  const zh = i18n.locale.startsWith('zh');
  const [period, setPeriod] = useState<UnifiedUsageQuery['window']>('weekly');
  const [runtime, setRuntime] = useState<UsageEngine | ''>('');
  const [bot, setBot] = useState('');
  const [group, setGroup] = useState('');
  const [tab, setTab] = useState<AttributionTab>('model');
  const [sourcesOpen, setSourcesOpen] = useState(false);
  const [quotaFocus, setQuotaFocus] = useState<string>();
  const [selectedDay, setSelectedDay] = useState<string>();
  const dayTrigger = useRef<HTMLButtonElement>(null);
  const [logSaveFailed, setLogSaveFailed] = useState(false);
  const sourceTrigger = useRef<HTMLButtonElement>(null);
  const sourcePanel = useRef<HTMLDivElement>(null);
  const popoverId = useId();
  const logs = useLocalUsageLogsOptIn();
  useInteractionLayer(sourcesOpen, { roots: [sourcePanel], trigger: sourceTrigger, outside: true, dismissOnTab: true,
    onClose: () => setSourcesOpen(false), onEnter: () => sourcePanel.current?.querySelector('button')?.focus({ preventScroll: true }) });
  const data = useUsageSettingsData(period, runtime, bot, group, tab === 'channel');
  const { read } = data;
  const snapshot = read.snapshot;
  const activity = snapshot?.activity;
  const channels = data.channels.filter(provider => provider.apiKeyConfigured || provider.oauthStatus?.status === 'connected'
    || provider.connectionState === 'available' || provider.connectionState === 'partial' || provider.spendBudget);
  const ids = new Set(channels.map(provider => provider.groupId || provider.id));
  const visibleChannels = channels.filter(provider => {
    const id = provider.groupId || provider.id;
    if (group) return group === id;
    if (!bot && (!runtime || usageChannelRuntime(provider) === runtime)) return true;
    return activity?.byChannel.some(row => row.key === id);
  });
  const visibleIds = new Set(visibleChannels.map(provider => provider.groupId || provider.id));
  const official = data.official.filter(account => visibleIds.has(account.groupId));
  const quotaProjection = groupQuotaEntriesByChannel(official, {
    loading: data.officialPending && official.length === 0 && !data.runtimeSnapshot,
    refreshFailed: data.officialFailed && official.length === 0 && !data.runtimeSnapshot,
    runtimeSnapshot: group ? undefined : data.runtimeSnapshot,
    suppressRuntimeCodex: data.channels.some(provider => provider.authMethod === 'oauth_chatgpt'),
  });
  const activeQuotaCards = quotaProjection.cards.filter(card => card.freshness !== 'unavailable');
  const offlineQuotaCards = quotaProjection.cards.filter(card => card.freshness === 'unavailable');
  const focusedOffline = offlineQuotaCards.find(card => card.id === quotaFocus);
  const remainingOfflineCards = focusedOffline
    ? offlineQuotaCards.filter(card => card.id !== focusedOffline.id)
    : offlineQuotaCards;
  useEffect(() => {
    if (quotaFocus && !quotaProjection.cards.some(card => card.id === quotaFocus)) setQuotaFocus(undefined);
  }, [quotaFocus, quotaProjection.cards]);
  const updateLog = (source: LocalUsageLog, checked: boolean) => {
    const saved = readLocalUsageLogsOptIn();
    setLogSaveFailed(!writeLocalUsageLogsOptIn(checked ? [...saved, source] : saved.filter(log => log !== source)));
  };
  const periodLabels = zh ? ['5h', '今日', '本周', '本月', '全部'] : ['5h', 'Today', 'This week', 'This month', 'All'];
  const groupName = (id: string) => data.channels.find(provider => (provider.groupId || provider.id) === id)?.name ?? id;
  const botName = (id: string) => data.bots.find(candidate => candidate.value === id)?.label ?? id;
  const interruptions = new Map(official.flatMap(account => account.snapshot.interruptions)
    .map(item => [item.runtimeIdentity.attemptId, item]));
  const partial = snapshot && [snapshot.l1, ...snapshot.l2.map(item => item.observation)].some(layer => layer.status !== 'observed');
  const all = (cn: string, en: string) => ({ value: '', label: zh ? cn : en });

  return <article className="usage-settings" aria-busy={Boolean(read.loading)}>
    <header className="usage-page-heading">
      <div><h1>{i18n.t('settings.usage')}</h1>
        <p>{zh ? '同一套筛选驱动全页用量，API 实付按原币种统计，订阅制外部引擎单独标注参考值。'
          : 'One set of filters for usage. API spend stays in its original currency, with separate estimates for subscriptions.'}</p></div>
      <div className="usage-heading-actions">
        <button ref={sourceTrigger} type="button" className="usage-ghost" aria-expanded={sourcesOpen} aria-controls={popoverId}
          onClick={() => setSourcesOpen(value => !value)}>
          {logs.length > 0 && <i className="usage-enabled-dot" />}{zh ? '数据源' : 'Data sources'}<PeerIcon name="chevronDown" size={12} />
        </button>
        <button type="button" className="usage-ghost" onClick={data.refresh} disabled={read.loading}>
          <PeerIcon name="refresh" size={13} />{zh ? '刷新' : 'Refresh'}
        </button>
        {sourcesOpen && <div className="usage-sources-popover" id={popoverId} ref={sourcePanel} role="group" aria-label={zh ? '本机日志与官方配额' : 'Local logs and official quotas'}>
          <strong>{zh ? '本机外部 CLI 日志与配额' : 'Local CLI logs and quotas'}</strong>
          {LOCAL_USAGE_LOGS.map(source => {
            const title = localLogNames[source] + (zh ? ' 本机日志' : ' local logs');
            return <div className="usage-source-row" key={source}>
              <div><strong>{title}</strong><small>{zh ? '从最近的会话开始，只读增量扫描' : 'Read-only incremental scan, newest sessions first'}</small></div>
              <Switch aria-label={title} checked={logs.includes(source)} onCheckedChange={checked => updateLog(source, checked)} />
            </div>;
          })}
          <div className="usage-source-row"><span>{zh ? '官方配额与余额' : 'Official quotas and balances'}</span>
            <button type="button" className="usage-inline-action" disabled={data.officialPending || !ids.size}
              onClick={() => void data.refreshOfficial([...ids])}>{data.officialPending ? (zh ? '正在刷新' : 'Refreshing') : (zh ? '立即刷新' : 'Refresh now')}</button></div>
          {logSaveFailed && <small role="status">{zh ? '无法保存本机日志设置' : 'Could not save local log settings'}</small>}
        </div>}
      </div>
    </header>

    <div className="usage-filter-bar">
      <div className="usage-segment" role="group" aria-label={zh ? '统计时段' : 'Usage period'}>
        {periods.map((key, index) => <button type="button" key={key ?? 'all'} aria-pressed={period === key}
          onClick={() => setPeriod(key)}>{periodLabels[index]}</button>)}
      </div>
      <div className="usage-filter-selects">
        <Dropdown className={runtime ? 'usage-filter-selected' : ''} ariaLabel={zh ? '执行引擎' : 'Engine'} value={runtime}
          options={[all('全部引擎', 'All engines'), ...usageEngines.map(value => ({ value, label: usageEngineLabel(value, zh) }))]}
          onChange={value => setRuntime(usageEngines.find(kind => kind === value) ?? '')} />
        <Dropdown className={bot ? 'usage-filter-selected' : ''} ariaLabel={zh ? '同事' : 'Bot'} value={bot}
          options={[all('全部同事', 'All bots'), ...data.bots]} onChange={setBot} />
        <Dropdown className={group ? 'usage-filter-selected' : ''} ariaLabel={zh ? '渠道' : 'Channel'} value={group}
          options={[all('全部渠道', 'All channels'), ...data.channels.map(channel => ({ value: channel.groupId || channel.id, label: channel.name }))]}
          onChange={setGroup} />
      </div>
    </div>
    <UsageReadStatus read={read} zh={zh} />
    {!snapshot && !read.error && <p role="status" className="usage-quiet">{zh ? '正在读取用量…' : 'Reading usage…'}</p>}
    {data.directoryFailed && <p role="status" className="usage-quiet">{zh ? '部分筛选选项暂不可用，可点击刷新重试。' : 'Some filters are unavailable. Refresh to retry.'}</p>}
    {partial && <p role="status" className="usage-quiet">{zh ? '部分来源暂不完整，正在显示已读取的用量。' : 'Some sources are incomplete. Showing available usage.'}</p>}
    {(data.officialPending || data.officialFailed) && <p className="usage-quiet" role="status">{data.officialPending
      ? (zh ? '正在刷新官方配额与余额…' : 'Refreshing official quotas and balances…')
      : (zh ? '部分官方数据读取失败，可再次刷新。' : 'Some official data could not be read. Refresh to retry.')}</p>}
    <section className="usage-channel-section" data-usage-channels aria-label={i18n.t('projectAgent.usageQuota.channelSection')}>
      <div className="usage-channel-section-head">
        <h2>{i18n.t('projectAgent.usageQuota.channelOverview')}</h2>
        {quotaFocus && <button type="button" className="usage-ghost" onClick={() => setQuotaFocus(undefined)}>
          <PeerIcon name="chevronLeft" size={12} />{i18n.t('projectAgent.usageQuota.backOverview')}
        </button>}
      </div>
      {focusedOffline
        ? <QuotaOfflinePanel
          card={focusedOffline}
          summary={presentQuotaChannel(focusedOffline, i18n.t, i18n.locale, Date.now(), true).summary}
          loading={Boolean(read.loading || data.officialPending)}
          onRetry={data.refresh}
          t={i18n.t}
        />
        : activeQuotaCards.length > 0
          ? <QuotaChannelGrid cards={activeQuotaCards} expandedId={quotaFocus} onSelect={setQuotaFocus} t={i18n.t} locale={i18n.locale} />
          : quotaProjection.state === 'loading'
            ? <p className="usage-quiet" role="status">{i18n.t('projectAgent.usageQuota.loadingQuotas')}</p>
            : quotaProjection.state === 'refresh_failed'
              ? <p className="usage-quiet" role="status">{zh ? '部分官方数据读取失败，可再次刷新。' : 'Some official data could not be read. Refresh to retry.'}</p>
              : <div className="usage-summary-meters">
                <button type="button" className="usage-text-action" onClick={() => setTab('engine')}>{zh ? '查看订阅配额' : 'View subscription quotas'}<PeerIcon name="chevronRight" size={11} /></button>
                <button type="button" className="usage-text-action" onClick={() => setTab('channel')}>{zh ? '查看渠道预算' : 'View channel budgets'}<PeerIcon name="chevronRight" size={11} /></button>
              </div>}
      {remainingOfflineCards.length > 0 && <div className="quota-offline-list">
        <p>{i18n.t('projectAgent.usageQuota.localEngines')}</p>
        {remainingOfflineCards.map(card => {
          const view = presentQuotaChannel(card, i18n.t, i18n.locale, Date.now());
          return <button key={card.id} type="button" className="quota-offline-row"
            data-channel-id={card.channelId} data-freshness={card.freshness} onClick={() => setQuotaFocus(card.id)}>
            <QuotaChannelBrandIcon channelId={card.channelId} providerName={card.name} size="nav" />
            <span>{card.name}</span>
            <small>{view.navSummary}</small>
          </button>;
        })}
      </div>}
    </section>
    <Overview zh={zh} totals={activity?.totals} />
    {activity && Object.keys(activity.unverifiedLocal ?? {}).length > 0 && <p className="usage-quiet">
      {zh ? '部分本机记录单列于引擎与配额。' : 'Some local usage appears separately under Engines & quotas.'}
    </p>}
    {activity && <UsageTrend activity={activity} all={!period} zh={zh} onDayDetails={(day, trigger) => {
      dayTrigger.current = trigger;
      setSelectedDay(day);
    }} />}
    <UsageAttribution tab={tab} setTab={setTab} i18n={i18n} activity={activity} snapshot={snapshot} runtime={runtime}
      groupName={groupName} botName={botName} providers={data.providers} logs={logs} openSources={() => { sourceTrigger.current?.scrollIntoView({ block: 'nearest' }); setSourcesOpen(true); }}
      official={official} channels={visibleChannels} month={data.month} budgets={data.budgets} pending={data.officialPending}
      reloadBudget={data.reloadBudget} refreshOfficial={data.refreshOfficial} />
    {interruptions.size > 0 && <section className="usage-interruptions-quiet">
      <h2>{zh ? '用量中断' : 'Usage interruptions'}</h2>
      {[...interruptions.values()].map(row => <p key={row.runtimeIdentity.attemptId}>
        {{ rate_limited: zh ? '请求限流' : 'Rate limited', quota_exhausted: zh ? '额度用尽' : 'Quota exhausted',
          usage_limit_unknown: zh ? '用量限制未知' : 'Unknown usage limit' }[row.kind]} · {row.conversationId} {row.matterId}
        {row.retryAfterMs != null && <UsageDeadline label={zh ? '可重试于' : 'Retry at'} value={(Date.parse(row.observedAt) + row.retryAfterMs) / 1000} zh={zh} />}
      </p>)}
    </section>}
    {snapshot && <Diagnostics snapshot={snapshot} logs={logs} zh={zh} official={official} />}
    {selectedDay && <Overlay ariaLabel={zh ? '当日明细' : 'Day details'} panelClassName="usage-day-dialog"
      restoreFocusRef={dayTrigger} onClose={() => setSelectedDay(undefined)}>
      {({ requestClose }) => <>
        <header><h2>{selectedDay}</h2><button type="button" className="usage-ghost" onClick={requestClose}
          aria-label={zh ? '关闭' : 'Close'}><PeerIcon name="close" size={16} /></button></header>
        <DayDetails day={selectedDay} query={data.query} identity={data.identity} i18n={i18n}
          groupName={groupName} botName={botName} providers={data.providers} />
      </>}
    </Overlay>}
  </article>;
}

function DayDetails({ day, query, identity, i18n, groupName, botName, providers }: {
  day: string; query: UnifiedUsageQuery; identity: string; i18n: I18nRuntime;
  groupName: (id: string) => string; botName: (id: string) => string; providers: readonly LlmProviderConfigView[];
}) {
  const zh = i18n.locale.startsWith('zh');
  const [from, until] = useMemo(() => {
    const [year, month, date] = day.split('-').map(Number) as [number, number, number];
    const end = new Date(year, month - 1, date + 1).getTime();
    return [new Date(year, month - 1, date).toISOString(), new Date(Math.min(Date.now(), end)).toISOString()];
  }, [day]);
  const { read, load } = useUnifiedUsage({
    ...query, window: undefined, activityInterval: 'hour', filters: { ...query.filters, from, until },
  }, identity);
  return <div className="usage-day-content">
    <UsageReadStatus read={read} zh={zh} />
    {read.error && <button type="button" className="usage-inline-action" onClick={() => void load()}>{zh ? '重试' : 'Retry'}</button>}
    {!read.snapshot && !read.error && <p role="status" className="usage-quiet">{zh ? '正在读取当日用量…' : 'Reading daily usage…'}</p>}
    {read.snapshot?.activity && <>
      <UsageTrend activity={read.snapshot.activity} all={false} zh={zh} />
      <div className="usage-stats-table-wrap"><UsageGroupTable tab="model" activity={read.snapshot.activity} i18n={i18n}
        groupName={groupName} botName={botName} providers={providers} /></div>
    </>}
  </div>;
}
