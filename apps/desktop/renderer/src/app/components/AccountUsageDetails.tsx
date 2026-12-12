import { useUnifiedUsage, type UsageRead } from '../../settings/unifiedUsage';
import { AccountLayerDetails, UsageReadStatus } from '../../settings/UsageAccountLayers';
import { PeerIcon } from '../../ui/icons';
import type { ReactNode } from "react";
import type { LlmSubscriptionQuota } from '@peer-agent/protocol';
import { describeQuotaChannel, usageAuth, usageDimension, usageFailure, usageMoney, usageNumber, usagePeriod, usageScope, usageSource, usageTime, usageWindow, usageWindows } from './accountUsagePresentation';
import { QuotaChannelBrandIcon } from '../../project-agent/usage/QuotaChannelBrandIcon';
import '../../styles/account-usage.css';
import '../../styles/channel-spend.css';

function ProjectedLayerDetails({ read, zh, described }: {
  read: UsageRead;
  zh: boolean;
  described: NonNullable<ReturnType<typeof describeQuotaChannel>>;
}) {
  const layer = read.snapshot?.l4;
  const budget = layer?.budget?.localBudget;
  const shown = [
    described.view.summary, described.view.metricText,
    ...described.view.rows.flatMap(row => [row.label, row.valueText, row.resetText]),
    described.view.credits?.label, described.view.credits?.value, described.view.credits?.detail,
  ].filter(Boolean).join('\n');
  const spend = (layer?.vendor?.spend ?? []).filter(item => !shown.includes(`${item.currency} ${item.amount}`));
  return <>
    <UsageReadStatus read={read} zh={zh} />
    {budget && <>
      <p>{zh ? '本月估算 / 限额' : 'Monthly estimate / limit'} · {budget.estimatedSpendUsd ?? '—'} / {budget.effectiveLimitUsd ?? '—'} USD</p>
      {budget.percentUsed != null && <progress aria-label={zh ? '月预算' : 'Monthly budget'} max={100} value={budget.percentUsed} />}
      {layer?.warning && <small className="usage-soft-warning">{zh ? '已使用至少 85% 的月预算' : 'At least 85% of monthly budget used'}</small>}
    </>}
    {spend.map((item, index) => <p key={`${item.period}-${item.currency}-${index}`}>{zh ? '官方账单' : 'Official spend'} · {item.period} · {item.currency} {item.amount}</p>)}
  </>;
}

export function AccountUsageDetails({ quota, loading, zh, onRefresh, budget, groupId, accountIdentity, providerName, channelId }: {
  groupId?: string; accountIdentity?: string; budget?: ReactNode; quota?: LlmSubscriptionQuota; loading: boolean; zh: boolean; onRefresh: () => void;
  providerName?: string; channelId?: string;
}) {
  const unified = useUnifiedUsage({ filters: { groupId }, refreshSubscription: true, refreshVendor: true }, accountIdentity, Boolean(groupId));
  const projected = unified.read.snapshot?.quotaChannels?.find(entry => !channelId || entry.channelId === channelId)
    ?? unified.read.snapshot?.quotaChannels?.find(entry => entry.sourceKind !== 'runtime');
  const described = projected ? describeQuotaChannel(projected, zh, Date.now(), providerName) : undefined;
  const windows = usageWindows(quota);
  const local = quota?.localUsage;
  const badge = loading ? (zh ? '查询中' : 'Loading') : quota?.stale ? (zh ? '已过期' : 'Stale')
    : quota && !quota.success && quota.status !== 'unsupported' ? (zh ? '暂不可用' : 'Unavailable') : quota?.partial ? (zh ? '部分数据' : 'Partial data') : '';
  const localMetrics = local ? [
    { label: zh ? '请求' : 'Requests', value: local.requests },
    { label: zh ? '输入 tokens' : 'Input tokens', value: local.inputTokens },
    { label: zh ? '输出 tokens' : 'Output tokens', value: local.outputTokens },
    ...(local.cacheReadTokens !== undefined ? [{ label: zh ? '缓存读取' : 'Cache read', value: local.cacheReadTokens }] : []),
    ...(local.cacheWriteTokens !== undefined ? [{ label: zh ? '缓存写入' : 'Cache write', value: local.cacheWriteTokens }] : []),
  ] : [];
  return <section className="account-usage" data-stale={quota?.stale || undefined} onClick={(event) => event.stopPropagation()}>
    <div className="account-usage-toolbar">
      <div className="account-usage-heading">
        <span className="account-usage-title">{zh ? '额度与用量' : 'Quota & usage'}</span>
        {badge && <span className="account-usage-badge">{badge}</span>}
      </div>
      <button type="button" className="account-usage-refresh" disabled={loading} onClick={() => { onRefresh(); if (groupId) void unified.load(true); }} aria-label={loading ? (zh ? '正在查询余额与用量' : 'Querying balance and usage') : (zh ? '刷新余额与用量' : 'Refresh balance and usage')}>
        <PeerIcon name="refresh" size={14} />
        <span>{zh ? '刷新' : 'Refresh'}</span>
      </button>
    </div>
    <div className="account-usage-body">
      <div className="account-usage-status" role="status" aria-live="polite" aria-busy={loading}>
        {loading && <p>{zh ? '正在获取最新数据…' : 'Fetching the latest data…'}</p>}
        {quota?.stale && <p>{zh ? '以下为上次查询结果，数据已过期，请刷新。' : 'Showing the previous observation. Data is stale; refresh to update.'}</p>}
        {quota && !quota.success && quota.status !== 'unsupported' && <p>{usageFailure(quota.status, zh)}</p>}
        {quota?.status === 'unsupported' && <p>{zh ? '此连接提供本地用量统计。' : 'Local usage is available for this connection.'}</p>}
      </div>
      {(described || (quota && quota.status !== 'unsupported')) && <section className="account-usage-vendor" aria-label={zh ? '厂商账户数据' : 'Vendor account data'}>
        <div className="account-usage-section-heading">
          <h4>{zh ? '厂商账户' : 'Vendor account'}{quota?.planLabel && <span className="account-usage-plan">{quota.planLabel}</span>}</h4>
          {quota?.fetchedAt && <time dateTime={quota.fetchedAt} title={usageTime(quota.fetchedAt, zh, true)}>{zh ? '更新于 ' : 'Updated '}{usageTime(quota.fetchedAt, zh)}</time>}
        </div>
        {described && <div className="account-usage-channel" data-tone={described.card.tone} data-channel-id={described.card.channelId}>
          <div className="account-usage-section-heading">
            <h4>
              <QuotaChannelBrandIcon channelId={described.card.channelId} providerName={providerName ?? described.card.name} />
              <span className="quota-channel-name-row">
                <strong className="quota-channel-name">{providerName ?? described.card.name}</strong>
                {described.card.planTier ? <span className="quota-plan-tier">{`· ${described.card.planTier}`}</span> : null}
              </span>
            </h4>
          </div>
          <p>{described.view.summary}{described.view.staleNote && <span className="quota-stale-note" title={described.view.staleTitle}>{` · ${described.view.staleNote}`}</span>}</p>
          {described.view.rows.map(row => <div className="account-usage-window" key={row.id} data-unavailable={row.unavailable || undefined}>
            <div className="account-usage-window-top"><strong>{row.label}</strong><span className="account-usage-percent">{row.valueText}</span></div>
            {row.resetText && <div className="account-usage-window-meta"><span>{row.resetText}</span></div>}
          </div>)}
          {described.view.credits && <p className="quota-credits"><span className="quota-credits-label"><PeerIcon name="bolt" size={13} />{described.view.credits.label}</span><strong>{described.view.credits.value}</strong>{described.view.credits.detail && <small className="quota-credits-detail">{described.view.credits.detail}</small>}</p>}
        </div>}
        {!described && !!quota?.balances?.length && <div className="account-usage-balances">
          {quota?.balances.map((balance, index) => <div className="account-usage-balance" key={`${balance.currency}-${index}`}>
            <span className="account-usage-label">{usageScope(balance.scope, zh)}{zh ? '余额' : ' balance'}<span className="account-usage-source">{usageSource(balance.source, zh)}</span></span>
            <strong title={`${balance.currency} ${balance.total}`}>{usageMoney(balance.total, balance.currency, zh)}</strong>
            <div className="account-usage-balance-parts">
              {balance.paid !== undefined && <span>{zh ? '充值' : 'Paid'} {usageMoney(balance.paid, balance.currency, zh)}</span>}
              {balance.granted !== undefined && <span>{zh ? '赠送' : 'Granted'} {usageMoney(balance.granted, balance.currency, zh)}</span>}
            </div>
          </div>)}
        </div>}
        {!described && !!windows.length && <div className="account-usage-windows">
          {windows.map((window, index) => {
            const view = usageWindow(window, zh);
            const name = window.label || (zh ? '订阅额度' : 'Subscription allowance');
            return <div className="account-usage-window" data-tone={view.tone} key={`${window.id}-${index}`}>
              <div className="account-usage-window-top"><strong>{name}</strong><span className="account-usage-percent">{view.text}{view.percent !== undefined && <small>{zh ? ' 已用' : ' used'}</small>}{view.tone === 'high' && <small className="account-usage-limit-label">{zh ? '接近上限' : 'Near limit'}</small>}</span></div>
              {view.percent !== undefined && <div className="account-usage-track" role="progressbar" aria-label={`${name}${zh ? '已用额度' : ' used allowance'}`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={view.percent} aria-valuetext={`${view.text} ${zh ? '已用' : 'used'}`}><span style={{ transform: `scaleX(${view.percent / 100})` }} /></div>}
              <div className="account-usage-window-meta">
                <span>{[usageScope(window.scope, zh), window.source ? usageSource(window.source, zh) : '', view.counts, view.remaining].filter(Boolean).join(' · ')}</span>
                {window.resetsAt && <time dateTime={window.resetsAt} title={usageTime(window.resetsAt, zh, true)}>{usageTime(window.resetsAt, zh)} {zh ? '重置' : 'reset'}</time>}
              </div>
            </div>;
          })}
        </div>}
        {!!quota?.spend?.length && <div className="account-usage-spend"><h5>{zh ? '消费' : 'Spend'}</h5><dl className="account-usage-metrics">{quota?.spend.map((item, index) => <div key={`${item.scope}-${item.period}-${index}`}><dt>{usageScope(item.scope, zh)} · {usagePeriod(item.period, zh)}</dt><dd title={`${item.currency} ${item.amount}`}>{usageMoney(item.amount, item.currency, zh)}</dd></div>)}</dl></div>}
        {!!quota?.unavailable?.length && <ul className="account-usage-notes">{quota?.unavailable.map((item, index) => <li key={index}><span className="account-usage-note-label">{usageDimension(item.dimension, zh)}</span><span>{item.reason}{item.requiredAuth && <span className="account-usage-auth">{usageAuth(item.requiredAuth, zh)}</span>}</span></li>)}</ul>}
      </section>}
      {described
        ? <ProjectedLayerDetails read={unified.read} zh={zh} described={described} />
        : <AccountLayerDetails read={unified.read} zh={zh} />}
      {budget}
      {local && <section className="account-usage-local" aria-label={zh ? 'Peer Agent 本地统计' : 'Peer Agent local usage'}>
        <div className="account-usage-section-heading"><h4>Peer Agent <span>{zh ? '本地统计' : 'local usage'}</span><span className="account-usage-badge">{zh ? '非账户总账' : 'Not the account ledger'}</span></h4>{local.estimatedCostUsd !== undefined && <span className="account-usage-estimate" title={String(local.estimatedCostUsd)}>{zh ? '估算费用 ' : 'Estimated ' }<strong>{usageMoney(local.estimatedCostUsd, 'USD', zh)}</strong></span>}</div>
        <dl className="account-usage-metrics">{localMetrics.map((item) => <div key={item.label}><dt>{item.label}</dt><dd title={usageNumber(item.value, zh)}>{usageNumber(item.value, zh, item.value >= 10000)}</dd></div>)}</dl>
        {(local.from || local.to) && <p className="account-usage-range" title={`${usageTime(local.from, zh, true)} – ${usageTime(local.to, zh, true)}`}>{usageTime(local.from, zh)} — {usageTime(local.to, zh)}</p>}
        <p className="account-usage-footnote">{local.note}</p>
      </section>}
    </div>
  </section>;
}
