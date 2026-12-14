import { useId, useRef, useState, type KeyboardEvent } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { ChannelBudgetView, LlmProviderConfigView, RuntimeKind, UnifiedUsageSnapshot, UsageActivity, UsageActivityMetrics, UsageActivityRow } from '@peer-agent/protocol';
import { ChannelSpendBudget } from '../app/components/ChannelSpendBudget';
import { Overlay } from '../app/components/Overlay';
import { SettingsDisclosureContent } from '../app/components/SettingsDisclosureContent';
import { budgetSummary } from '../app/components/accountUsagePresentation';
import { roleTranslationKey } from '../app/components/settings/modelRoutingPanelState';
import { isImeKey } from '../chat/state/compositionGuard';
import { formatCurrencyTotals, formatMoney, formatTokens, quotaItems, type ChannelUsage } from '../project-agent/usage/usageQuotaModel';
import { PeerIcon } from '../ui/icons';
import { engineLabel } from './runtimeCatalog';
import { OfficialWindows } from './UsageAccountLayers';
import { observationTime, usageReason, type LocalUsageLog } from './unifiedUsage';
import { usageChannelRuntime } from './useUsageSettingsData';

const tabs = ['model', 'bot', 'engine', 'channel', 'role'] as const;
export type AttributionTab = typeof tabs[number];
export const usageEngines = ['peer', 'codex', 'claude_code', 'antigravity', 'acp'] as const;
export type UsageEngine = typeof usageEngines[number];
export function usageEngineLabel(kind: UsageEngine, zh: boolean): string {
  return kind === 'antigravity' ? 'Antigravity' : engineLabel(kind, zh);
}

const usageFields = [
  ['input', 'inputTokens', 'inputPrice'], ['output', 'outputTokens', 'outputPrice'],
  ['cacheRead', 'cacheReadTokens', 'cacheReadPrice'], ['cacheWrite', 'cacheWriteTokens', 'cacheWritePrice'],
] as const;

export function UsageMeter({ label, text, percent, budget = false }: {
  label: string; text: string; percent: number; budget?: boolean;
}) {
  return <div className="usage-meter" data-budget={budget || undefined}>
    <div><span>{label}</span><strong>{text}</strong></div>
    <progress value={Math.max(0, Math.min(100, percent))} max={100} aria-label={label} aria-valuetext={text} />
  </div>;
}

export function costText(row: UsageActivityMetrics | undefined, locale: string) {
  const api = formatCurrencyTotals(row?.apiActualByCurrency, locale);
  const reference = formatCurrencyTotals(row?.subscriptionEquivalentByCurrency, locale);
  return [api, reference && `≈ ${reference}`].filter(Boolean).join(' · ') || '—';
}

function UsageBreakdown({ row, i18n, label, source, pricing }: {
  row: UsageActivityRow; i18n: I18nRuntime; label: string; source: string; pricing?: LlmProviderConfigView;
}) {
  const panel = useId();
  const [open, setOpen] = useState(false);
  const zh = i18n.locale.startsWith('zh');
  const average = row.totalTokens > 0
    ? ([row.apiActualByCurrency, row.subscriptionEquivalentByCurrency] as const).flatMap((costs, index) =>
      Object.entries(costs ?? {}).flatMap(([currency, amount]) => {
        if (amount === undefined) return [];
        const unitRate = amount * 1_000_000 / row.totalTokens;
        return (index ? '≈ ' : '') + formatMoney(unitRate, currency, i18n.locale);
      })).join(' · ')
    : '';
  return <div className="usage-stats-name">
    <div className="usage-model-name">
      <strong title={label}>{label}</strong>
      {row.subscription && <span className="usage-reference-tag">{zh ? '订阅参考' : 'Subscription reference'}</span>}
    </div>
    <div className="usage-stats-meta-row">
      {source && <span className="usage-stats-sub" title={source}>{source}</span>}
      <button className="usage-breakdown__trigger" type="button" aria-expanded={open} aria-controls={panel} onClick={() => setOpen(value => !value)}>
        <span>{i18n.t('settings.usage.breakdown')}</span>
        <PeerIcon className="usage-breakdown__chevron" name="chevronRight" size={12} />
      </button>
    </div>
    <SettingsDisclosureContent expanded={open} id={panel}>
      <div className="usage-breakdown__panel">
        <dl className="usage-breakdown__grid">{usageFields.map(([label, field, price]) =>
          <div className="usage-breakdown__item" key={field}>
            <dt className="usage-breakdown__label">{i18n.t(`settings.usage.col.${label}`)}</dt>
            <dd className="usage-breakdown__value" title={pricing?.[price] == null ? undefined
              : i18n.t('settings.usage.breakdown.currentRate', { rate: formatMoney(pricing[price], pricing.currency ?? 'USD', i18n.locale) })}>{row[field].toLocaleString(i18n.locale)}</dd>
          </div>)}</dl>
        {average && <small className="usage-breakdown__rate">{i18n.t('settings.usage.breakdown.averageRate', { rate: average })}</small>}
      </div>
    </SettingsDisclosureContent>
  </div>;
}

export function UsageGroupTable({ tab, activity, i18n, groupName, botName, providers }: {
  tab: 'model' | 'bot' | 'role'; activity: UsageActivity; i18n: I18nRuntime;
  groupName: (id: string) => string; botName: (id: string) => string; providers: readonly LlmProviderConfigView[];
}) {
  const zh = i18n.locale.startsWith('zh');
  const rows = { model: activity.byModel, bot: activity.byBot, role: activity.byRole }[tab];
  const name = { model: zh ? '模型' : 'Model', bot: zh ? '同事 Bot' : 'Bot', role: zh ? '分工角色' : 'Role' }[tab];
  if (!rows.length) return <p className="usage-quiet">{zh ? '此范围内暂无使用记录' : 'No usage in this range'}</p>;
  return <table className="usage-stats-table usage-attribution-table">
    <thead><tr><th>{name}</th><th>{zh ? '占比' : 'Share'}</th>
      <th>{tab === 'model' ? i18n.t('settings.usage.col.requests') : (zh ? '回合' : 'Turns')}</th>
      <th>{zh ? '总 Token' : 'Total tokens'}</th><th>{zh ? '费用' : 'Cost'}</th></tr></thead>
    <tbody>{rows.map(row => {
      const roleKey = tab === 'role' && row.key ? roleTranslationKey(row.key === 'work_session' ? 'session_worker' : row.key) : null;
      const label = row.key
        ? (tab === 'bot' ? botName(row.key) : roleKey ? i18n.t(roleKey) : row.key)
        : (zh ? '未归属' : 'Unattributed');
      const source = row.groupId
        ? groupName(row.groupId)
        : row.runtimeKind
          ? (row.runtimeKind === 'antigravity'
            ? 'Antigravity'
            : engineLabel(row.runtimeKind as RuntimeKind, zh) ?? row.runtimeKind)
          : '';
      const pricing = row.groupId && tab === 'model' ? providers.find(provider =>
        (provider.groupId || provider.id) === row.groupId && provider.model === row.key) : undefined;
      const share = activity.totals.totalTokens ? Math.round(row.totalTokens / activity.totals.totalTokens * 100) : 0;
      const count = tab === 'model' ? row.providerRequestCount : row.turns;
      const unknownCount = tab === 'model' && row.unknownRequestCounts > 0;
      return <tr key={JSON.stringify([row.key, row.groupId, row.runtimeKind, row.subscription])}>
        <td>{tab === 'model' ? <UsageBreakdown row={row} label={label} source={source} i18n={i18n} pricing={pricing} /> : <strong>{label}</strong>}</td>
        <td><span className="usage-share"><progress aria-label={zh ? 'Token 占比' : 'Token share'} value={share} max={100} />{share}%</span></td>
        <td>{unknownCount && !count ? '—' : count.toLocaleString(i18n.locale) + (unknownCount ? '+' : '')}</td>
        <td title={row.totalTokens.toLocaleString(i18n.locale)}>{formatTokens(row.totalTokens, 'en-US')}</td>
        <td><strong>{costText(row, i18n.locale)}</strong></td>
      </tr>;
    })}</tbody>
  </table>;
}

type AccountProps = {
  zh: boolean;
  official: readonly ChannelUsage[];
  channels: readonly LlmProviderConfigView[];
  pending: boolean;
  refreshOfficial: (ids: readonly string[], kind: 'both' | 'vendor') => void;
};

function EngineTable({ zh, official, channels, pending, refreshOfficial, runtime, activity, snapshot, logs, openSources }: AccountProps & {
  runtime: UsageEngine | '';
  activity?: UsageActivity;
  snapshot?: UnifiedUsageSnapshot;
  logs: readonly LocalUsageLog[];
  openSources: () => void;
}) {
  const engineGroups = (engine: UsageEngine) => channels.filter(provider =>
    usageChannelRuntime(provider) === engine).map(provider => provider.groupId || provider.id);

  const engines = usageEngines.filter(kind => (!runtime || runtime === kind)
    && (kind !== 'acp' || runtime === kind || activity?.byRuntime.some(row => row.key === kind)));
  const locale = zh ? 'zh-CN' : 'en-US';
  return <table className="usage-attribution-table usage-account-table">
    <thead><tr><th>{zh ? '执行引擎' : 'Engine'}</th><th>{zh ? '订阅窗口 / 计费方式' : 'Subscription / billing'}</th>
      <th>{zh ? '总 Token' : 'Total tokens'}</th><th>{zh ? '费用 / 参考' : 'Cost / reference'}</th><th>{zh ? '操作' : 'Actions'}</th></tr></thead>
    <tbody>{engines.map(engine => {
      const local = engine === 'codex' || engine === 'claude_code' || engine === 'antigravity';
      const optedIn = local && logs.includes(engine);
      const observation = snapshot?.l2.find(item => item.source === engine)?.observation;
      const ids = engineGroups(engine);
      const accounts = official.filter(account =>
        ids.includes(account.groupId) && account.snapshot.l3.status === 'observed');
      const row = activity?.byRuntime.find(row => row.key === engine);
      const unverified = local ? activity?.unverifiedLocal?.[engine] : undefined;
      const logStatus = !optedIn ? (zh ? '未开启本机日志' : 'Local logs off')
        : !observation ? (zh ? '等待本机日志' : 'Waiting for local logs')
          : observation.status === 'observed' ? (zh ? '本机日志已读取' : 'Local logs read')
            : observation.status === 'partial' ? (zh ? '本机日志已读取部分记录' : 'Local logs partially read')
              : (zh ? '本机日志暂不可用' : 'Local logs unavailable');
      return <tr key={engine}>
        <td><strong>{usageEngineLabel(engine, zh)}</strong><small>{local ? logStatus : (zh ? 'Peer 中的使用记录' : 'Usage recorded in Peer')}</small></td>
        <td>{accounts.length ? accounts.map(account => <div key={account.groupId} className="usage-engine-account" title={observationTime(account.snapshot.l3.observedAt, zh)}>
          <small>{account.provider.name}</small><OfficialWindows layer={account.snapshot.l3} zh={zh} />
        </div>) : local ? (ids.length ? (zh ? '刷新以查询订阅窗口' : 'Refresh to see subscription windows')
          : (zh ? '未连接订阅账号' : 'No subscription account connected')) : (zh ? '随服务商计费' : 'Billed by provider')}</td>
        <td>{row ? formatTokens(row.totalTokens, 'en-US') : '—'}
          {unverified && <small>{zh ? '另有本机记录' : 'Additional local usage'} · {formatTokens(unverified.totalTokens, 'en-US')}</small>}</td>
        <td><strong>{costText(row, locale)}</strong>{unverified && <small>{costText(unverified, locale)}</small>}</td>
        <td><div className="usage-row-actions">
          {ids.length > 0 && <button type="button" className="usage-inline-action" disabled={pending}
            onClick={() => refreshOfficial(ids, 'both')}>{zh ? '刷新配额' : 'Refresh quota'}</button>}
          {local && !optedIn && <button type="button" className="usage-inline-action" onClick={openSources}>{zh ? '去启用' : 'Enable logs'}</button>}
        </div></td>
      </tr>;
    })}</tbody>
  </table>;
}

function ChannelTable({ zh, channels, official, budgets, activity, month, pending, refreshOfficial, reloadBudget }: AccountProps & {
  budgets: Record<string, ChannelBudgetView>;
  activity?: UsageActivity;
  month?: UsageActivity;
  reloadBudget: (id: string) => Promise<ChannelBudgetView>;
}) {
  const [editId, setEditId] = useState<string>();
  const budgetTrigger = useRef<HTMLButtonElement>(null);
  const locale = zh ? 'zh-CN' : 'en-US';
  const editing = channels.find(provider => (provider.groupId || provider.id) === editId);
  if (!channels.length) return <p className="usage-quiet">{zh ? '此范围内没有已连接渠道' : 'No connected channels in this view'}</p>;
  return <>
    <table className="usage-attribution-table usage-account-table">
      <thead><tr><th>{zh ? '服务商渠道' : 'Channels'}</th><th>{zh ? '本月预算水位' : 'Monthly budget'}</th>
        <th>{zh ? '官方余额' : 'Official balance'}</th><th>{zh ? '操作' : 'Actions'}</th></tr></thead>
      <tbody>{channels.map(provider => {
        const id = provider.groupId || provider.id;
        const account = official.find(account => account.groupId === id);
        const view = budgets[id] ?? account?.snapshot.l4.budget;
        const budget = view?.localBudget;
        const vendor = account?.snapshot.l4.vendor;
        const amounts = quotaItems(account ? [account] : []);
        const periodUsage = activity?.byChannel.find(row => row.key === id);
        const monthSpend = formatCurrencyTotals(month?.byChannel.find(row => row.key === id)?.apiActualByCurrency, locale);
        const balance = amounts.filter(item => item.kind === 'balance');
        return <tr key={id}>
          <td><strong>{provider.name}</strong>{periodUsage && <small>{zh ? '所选时段' : 'Selected period'} · {formatTokens(periodUsage.totalTokens, 'en-US')} Token · {costText(periodUsage, locale)}</small>}</td>
          <td>{budget?.percentUsed != null
            ? <UsageMeter budget label={zh ? '本月已用' : 'Spent this month'} text={budgetSummary(budget, zh)} percent={budget.percentUsed} />
            : budget ? <span>{budgetSummary(budget, zh)} · {zh ? '未设上限' : 'No limit set'}</span>
              : <span className="usage-quiet">{monthSpend && <>{zh ? '本月已用' : 'Spent this month'} {monthSpend} · </>}
                {zh ? '未设月度预算' : 'No monthly budget'}</span>}</td>
          <td>{balance.length ? balance.map(item => <strong key={item.id}>{formatMoney(item.amount!, item.currency, locale)}</strong>)
            : <small>{vendor ? usageReason(vendor.missingReason, zh) : (zh ? '可按需刷新' : 'Refresh on demand')}</small>}
            {amounts.filter(item => item.kind === 'spend').map(item => <small key={item.id}>
              {zh ? '官方账单' : 'Bill'} · {item.metadata} · {formatMoney(item.amount!, item.currency, locale)}
            </small>)}</td>
          <td><div className="usage-row-actions">
            {provider.authMethod === 'api_key' && <button type="button" className="usage-inline-action" onClick={event => {
              budgetTrigger.current = event.currentTarget;
              setEditId(id);
            }}>{budget ? (zh ? '调整预算' : 'Edit budget') : (zh ? '设置预算' : 'Set budget')}</button>}
            <button type="button" className="usage-inline-action" disabled={pending} onClick={() => refreshOfficial([id], 'vendor')}>
              {zh ? '刷新余额' : 'Refresh balance'}</button>
          </div></td>
        </tr>;
      })}</tbody>
    </table>
    {editId && editing && <Overlay ariaLabel={zh ? '月度支出预算' : 'Monthly spend budget'} panelClassName="usage-budget-dialog"
      restoreFocusRef={budgetTrigger} onClose={() => setEditId(undefined)}>
      {({ requestClose }) => <>
        <header><h2>{editing.name}</h2><button type="button" className="usage-ghost" onClick={requestClose} aria-label={zh ? '关闭' : 'Close'}><PeerIcon name="close" size={16} /></button></header>
        <ChannelSpendBudget groupId={editId} selectedGroup={editId} onSelectGroup={() => {}}
          gemini={editing.channelId === 'google-ai'} view={budgets[editId]} zh={zh} reload={reloadBudget} />
      </>}
    </Overlay>}
  </>;
}

export function UsageAttribution({ tab, setTab, i18n, activity, snapshot, runtime, groupName, botName, providers, logs, openSources, official, channels, budgets, month, reloadBudget, pending, refreshOfficial }: {
  tab: AttributionTab; setTab: (tab: AttributionTab) => void; i18n: I18nRuntime;
  activity?: UsageActivity; snapshot?: UnifiedUsageSnapshot; runtime: UsageEngine | '';
  groupName: (id: string) => string; botName: (id: string) => string; providers: readonly LlmProviderConfigView[];
  logs: readonly LocalUsageLog[]; openSources: () => void;
  budgets: Record<string, ChannelBudgetView>; month?: UsageActivity; reloadBudget: (id: string) => Promise<ChannelBudgetView>;
} & Omit<AccountProps, 'zh'>) {
  const id = useId();
  const zh = i18n.locale.startsWith('zh');
  const labels = zh ? ['按模型', '按同事 Bot', '按引擎与配额', '按渠道与预算', '按角色'] : ['Models', 'Bots', 'Engines & quotas', 'Channels & budgets', 'Roles'];
  function moveTab(event: KeyboardEvent, index: number) {
    if (isImeKey(event)) return;
    const next = event.key === 'ArrowRight' ? (index + 1) % tabs.length
      : event.key === 'ArrowLeft' ? (index + tabs.length - 1) % tabs.length
        : event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    setTab(tabs[next]!);
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus({ preventScroll: true });
  }
  const accounts = { zh, channels, official, pending, refreshOfficial };
  return <section className="usage-attribution">
    <div className="usage-tabs" role="tablist" aria-label={zh ? '用量归因' : 'Usage attribution'}>
      {tabs.map((key, index) => <button key={key} type="button" id={`${id}-${key}`} role="tab"
        aria-controls={`${id}-panel`} aria-selected={tab === key} tabIndex={tab === key ? 0 : -1}
        onClick={() => setTab(key)} onKeyDown={event => moveTab(event, index)}>{labels[index]}</button>)}
    </div>
    <div className="usage-stats-table-wrap" id={`${id}-panel`} role="tabpanel" aria-labelledby={`${id}-${tab}`}>
      {tab === 'engine' ? <EngineTable {...accounts} runtime={runtime} activity={activity} snapshot={snapshot} logs={logs} openSources={openSources} />
        : tab === 'channel' ? <ChannelTable {...accounts} activity={activity} month={month} budgets={budgets} reloadBudget={reloadBudget} />
          : activity ? <UsageGroupTable tab={tab} activity={activity} i18n={i18n} groupName={groupName} botName={botName} providers={providers} /> : null}
    </div>
  </section>;
}
