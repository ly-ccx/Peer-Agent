import { useEffect, useState, type ReactNode } from 'react';
import type { RuntimeKind, UnifiedUsageQuery, UnifiedUsageSnapshot, UsageObservationPage } from '@peer-agent/protocol';
import { formatCurrencyTotals } from '../project-agent/usage/usageQuotaModel';
import { accountUsageViewIdentity } from '../app/components/accountUsageIdentity';
import { clientApi } from '../clientApi';
import { Dropdown } from '../app/components/Dropdown';
import { engineLabel } from './runtimeCatalog';
import { BudgetAndBalances, OfficialWindows, UsageDeadline, UsageReadStatus } from './UsageAccountLayers';
import { LOCAL_USAGE_LOGS, readLocalUsageLogsOptIn, usageReason, useLocalUsageLogsOptIn, useUnifiedUsage, writeLocalUsageLogsOptIn, type LocalUsageLog } from './unifiedUsage';

type Choice = { value: string; label: string; revision?: string };
const windows = ['5h', 'daily', 'weekly', 'monthly', ''] as const;
const engines = ['peer', 'codex', 'claude_code'] as const;
function Layer({ title, children }: { title: string; children: ReactNode }) {
  return <section className="usage-layer settings-card"><h3>{title}</h3>{children}</section>;
}
function LedgerCost({ totals, zh }: { totals: NonNullable<UsageObservationPage['page']>['totals']; zh: boolean }) {
  const locale = zh ? 'zh-CN' : 'en-US';
  const api = formatCurrencyTotals(totals.apiActualByCurrency, locale);
  const equivalent = formatCurrencyTotals(totals.subscriptionEquivalentByCurrency, locale);
  return <>{api && <p>{zh ? 'API 实耗' : 'API spend'} · {api}</p>}
    {equivalent && <p title={zh ? '按统一模型目录 API 标价折算（订阅制参考）' : 'Estimated at catalog API rates for subscription reference'}>
      {zh ? '订阅折算' : 'Subscription equivalent'} ≈ {equivalent}
    </p>}</>;
}
function Ledger({ layer, zh }: { layer: UsageObservationPage; zh: boolean }) {
  const totals = layer.page?.totals;
  const metrics = [
    ['inputTokens', '输入', 'Input'], ['outputTokens', '输出', 'Output'], ['cacheReadTokens', '缓存读取', 'Cache read'],
    ['cacheWriteTokens', '缓存写入', 'Cache write'], ['turns', '回合', 'Turns'], ['providerRequestCount', '服务商请求', 'Provider requests'],
  ] as const;
  return <><small>Peer Ledger · tokens · {({ observed: zh ? '已观测' : 'Observed', partial: zh ? '部分覆盖' : 'Partial', unavailable: zh ? '不可用' : 'Unavailable' })[layer.status]}</small>
    {totals ? <dl>{metrics.map(([key, cn, en]) => <div key={key}><dt>{zh ? cn : en}</dt><dd>{totals[key]?.toLocaleString() ?? '—'}</dd></div>)}</dl> : <p>{usageReason(layer.missingReason, zh)}</p>}
    {totals && <LedgerCost totals={totals} zh={zh} />}
    {Number(totals?.unknownRequestCounts) > 0 && <small>{zh ? '请求数未知' : 'Unknown request counts'} · {totals?.unknownRequestCounts}</small>}
    {Number(totals?.missingPrices) > 0 && <small>{zh ? '缺少价格' : 'Missing prices'} · {totals?.missingPrices}</small>}
  </>;
}
function LocalLogs({ items, zh }: { items: UnifiedUsageSnapshot['l2']; zh: boolean }) {
  if (!items.length) return <p>{zh ? '未开启本机 CLI 日志扫描（按需开启，零推理、只读增量）' : 'Local CLI scanning is off. Opt in for read-only incremental scans with zero inference.'}</p>;
  return <>{items.map(({ source, observation }) => {
    const coverage = observation.coverage, totals = observation.page?.totals;
    return <div key={source}><strong>{engineLabel(source, zh)}</strong>
      {totals && <p>{zh ? '输入 / 输出 tokens' : 'Input / output tokens'} · {totals.inputTokens ?? '—'} / {totals.outputTokens ?? '—'} · {zh ? '去重后记录' : 'Deduplicated observations'} {totals.observations ?? '—'}</p>}
      {totals && <LedgerCost totals={totals} zh={zh} />}
      {Number(totals?.missingPrices) > 0 && <small>{zh ? '未定价记录' : 'Unpriced observations'} · {totals?.missingPrices}</small>}
      {coverage && <small>{coverage.files} {zh ? '个文件' : 'files'} · {coverage.scannedBytes} B · {coverage.partial ? (zh ? '部分覆盖' : 'Partial coverage') : (zh ? '已覆盖' : 'Covered')} · {zh ? '损坏行' : 'Damaged lines'} {coverage.damagedLines} · {zh ? '缺口' : 'Gaps'} {coverage.gaps}</small>}
      {observation.missingReason && <small>{usageReason(observation.missingReason, zh)}</small>}</div>;
  })}</>;
}
export function UnifiedUsagePanel({ zh, refreshSequence }: { zh: boolean; refreshSequence: number }) {
  const [window, setWindow] = useState<UnifiedUsageQuery['window']>();
  const [runtime, setRuntime] = useState<RuntimeKind | ''>('');
  const [bot, setBot] = useState(''), [group, setGroup] = useState('');
  const [bots, setBots] = useState<Choice[]>([]), [groups, setGroups] = useState<Choice[]>([]);
  const [filtersUnavailable, setFiltersUnavailable] = useState(false);
  const [accountChange, setAccountChange] = useState(0);
  useEffect(() => {
    const invalidate = () => setAccountChange(value => value + 1);
    const offAuthorized = clientApi.onLlmOAuthAuthorized(invalidate);
    const offRefreshed = clientApi.onLlmOAuthRefreshed(invalidate);
    return () => { offAuthorized(); offRefreshed(); };
  }, []);
  const logs = useLocalUsageLogsOptIn();
  const [logSaveFailed, setLogSaveFailed] = useState(false);
  const toggleLog = (source: LocalUsageLog) => {
    const current = readLocalUsageLogsOptIn();
    setLogSaveFailed(!writeLocalUsageLogsOptIn(current.includes(source)
      ? current.filter(log => log !== source) : [...current, source]));
  };
  useEffect(() => {
    let live = true;
    setFiltersUnavailable(false);
    void clientApi.projectAgentList().then(r => {
      if (live && !r.ok) setFiltersUnavailable(true);
      if (live && r.ok) setBots((r.items ?? []).map(b => ({ value: b.workspaceId, label: b.profile.displayName })));
    }).catch(() => { if (live) setFiltersUnavailable(true); });
    void clientApi.llmListProviders().then(rows => {
      const unique = new Map(rows.map(p => [p.groupId || p.id, { value: p.groupId || p.id, label: p.name, revision: accountUsageViewIdentity(p) }]));
      if (live) setGroups([...unique.values()]);
    }).catch(() => { if (live) setFiltersUnavailable(true); });
    return () => { live = false; };
  }, [refreshSequence, accountChange]);
  const query: UnifiedUsageQuery = { window, timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    filters: { runtimeKind: runtime || undefined, botId: bot || undefined, groupId: group || undefined }, localLogs: logs };
  const { read, load } = useUnifiedUsage(query, JSON.stringify([accountChange, groups.find(g => g.value === group)?.revision]), true, refreshSequence);
  const snapshot = read.snapshot;
  const all = (cn: string, en: string) => ({ value: '', label: zh ? cn : en });
  return <div className="usage-unified" aria-busy={read.loading}>
    <div className="usage-unified-toolbar">
      <div className="usage-window-tabs">{windows.map((w, i) => <button type="button" key={w} aria-pressed={(window ?? '') === w} onClick={() => setWindow(w || undefined)}>{(zh ? ['5h','今日','本周','本月','全部'] : ['5h','Today','Week','Month','All'])[i]}</button>)}</div>
      <Dropdown ariaLabel={zh ? '执行引擎' : 'Engine'} value={runtime} options={[all('全部引擎','All engines'), ...engines.map(k => ({ value: k, label: engineLabel(k, zh) }))]} onChange={v => setRuntime(engines.find(k => k === v) ?? '')} />
      <Dropdown ariaLabel={zh ? '同事' : 'Bot'} value={bot} options={[all('全部同事','All bots'), ...bots]} onChange={setBot} />
      <Dropdown ariaLabel={zh ? '渠道' : 'Channel'} value={group} options={[all('全部渠道','All channels'), ...groups]} onChange={setGroup} />
      {LOCAL_USAGE_LOGS.map(k => <button type="button" className="ui-button" role="switch" aria-checked={logs.includes(k)} key={k}
        onClick={() => toggleLog(k)}>{k === 'codex' ? 'Codex' : 'Claude'} {zh ? '本机日志' : 'local logs'}</button>)}
      <button type="button" className="ui-button" disabled={!group || read.loading} onClick={() => void load(true)}>{zh ? '刷新官方配额' : 'Refresh quotas'}</button>
    </div>{logSaveFailed && <p role="status">{zh ? '无法保存本机日志设置' : 'Could not save local log settings'}</p>}{filtersUnavailable && <p role="status">{zh ? '部分筛选选项暂不可用，可点击刷新重试。' : 'Some filters are unavailable. Refresh to retry.'}</p>}<UsageReadStatus read={read} zh={zh} />
    {snapshot && <><div className="usage-layers-grid">
      <Layer title={zh ? 'L1 · Peer 权威账本' : 'L1 · Peer ledger'}><Ledger layer={snapshot.l1} zh={zh} /></Layer>
      <Layer title={zh ? 'L2 · 本机外部 CLI 日志' : 'L2 · Local CLI logs'}><LocalLogs items={snapshot.l2} zh={zh} /></Layer>
      <Layer title={zh ? 'L3 · 官方订阅窗口' : 'L3 · Official subscription windows'}><OfficialWindows layer={snapshot.l3} zh={zh} /></Layer>
      <Layer title={zh ? 'L4 · 渠道余额与月度预算' : 'L4 · Channel balances and monthly budget'}><BudgetAndBalances layer={snapshot.l4} zh={zh} /></Layer>
    </div>{snapshot.catalogVersion && <small>{zh ? '定价目录' : 'Pricing catalog'} {snapshot.catalogVersion} · models.dev + genai-prices</small>}
    {snapshot.interruptions.length > 0 && <section className="usage-interruptions settings-card"><h3>{zh ? '限流中断' : 'Quota interruptions'}</h3>
      {snapshot.interruptions.map(row => {
        const retryAt = row.retryAfterMs == null ? undefined : (Date.parse(row.observedAt) + row.retryAfterMs) / 1000;
        const label = { rate_limited: zh ? '请求限流' : 'Rate limited', quota_exhausted: zh ? '额度用尽' : 'Quota exhausted',
          usage_limit_unknown: zh ? '用量限制未知' : 'Unknown usage limit' }[row.kind];
        return <p key={row.runtimeIdentity.attemptId}>{label} · {row.conversationId} {row.matterId}
          {retryAt != null && <UsageDeadline label={zh ? '可重试于' : 'Retry at'} value={retryAt} zh={zh} />}</p>;
      })}
      <small>{zh ? '会话、工作树与证据已保留。继续前请复核原尝试。' : 'Conversation, worktree and evidence are retained. Reconcile the attempt before resuming.'}</small>
    </section>}</>}
  </div>;
}
