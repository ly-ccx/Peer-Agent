import './unified-usage.css';
import { useEffect, useState } from 'react';
import type { UnifiedUsageSnapshot } from '@peer-agent/protocol';
import { observationTime, usageReason, type UsageRead } from './unifiedUsage';

function fields(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}
export function UsageReadStatus({ read, zh }: { read: UsageRead; zh: boolean }) {
  if (read.stale && read.snapshot) return <p role="status">{zh ? 'Core 暂不可达 · 显示上次权威快照' : 'Core unavailable · showing last authoritative snapshot'} · {observationTime(read.snapshot.observedAt, zh)} · {zh ? '陈旧' : 'Stale'}</p>;
  if (read.error) return <p role="status">{zh ? '无法读取用量' : 'Unable to read usage'} · {read.error}</p>;
  return null;
}
export function UsageDeadline({ value, zh, label }: { value: unknown; zh: boolean; label: string }) {
  const [now, setNow] = useState(Date.now);
  const timestamp = typeof value === 'number' ? value * 1000 : typeof value === 'string' ? Date.parse(value) : NaN;
  const minutes = Math.ceil((timestamp - now) / 60_000);
  const upcoming = minutes > 0;
  useEffect(() => {
    if (!upcoming) return;
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, [upcoming]);
  if (!Number.isFinite(timestamp)) return null;
  return <small>{label} · {observationTime(value, zh)}
    {upcoming && <> · {minutes} {zh ? '分钟后' : 'min remaining'}</>}</small>;
}
export function usageWindowLabel(value: string | undefined, zh: boolean) {
  if (value === '5h' || value === 'primary_window') return zh ? '5h 窗口' : '5h window';
  if (value === 'weekly' || value === 'secondary_window') return zh ? '周窗口' : 'Weekly window';
  if (value === 'session') return zh ? '会话窗口' : 'Session window';
  return value ?? (zh ? '订阅窗口' : 'Subscription window');
}
export function OfficialWindows({ layer, zh }: { layer: UnifiedUsageSnapshot['l3']; zh: boolean }) {
  if (layer.status !== 'observed') return <p>{usageReason(layer.missingReason, zh)}</p>;
  const vendor = fields(fields(layer).vendor);
  const windows = [...(layer.windows ?? []), ...(Array.isArray(vendor.windows) ? vendor.windows.map(fields) : [])];
  return <>{windows.map((item, index) => {
    const nested = item.window;
    const window = nested !== null && typeof nested === 'object' && !Array.isArray(nested) ? fields(nested) : item;
    const name = usageWindowLabel(typeof (window.id ?? window.window) === 'string' ? String(window.id ?? window.window) : undefined, zh);
    const remaining = window.remainingPercent;
    const prediction = fields(item.burnRate);
    const estimated = observationTime(prediction.estimatedLimitAt, zh);
    const start = observationTime(prediction.sampleStart, zh), end = observationTime(prediction.sampleEnd, zh);
    return <div className="usage-official-window" key={name + index}><strong>{name}</strong>
      {typeof remaining === 'number' && Number.isFinite(remaining) && <>
        <span>{zh ? '剩余' : 'Remaining'} {Number(remaining.toFixed(1))}%</span>
        <progress aria-label={name} value={100 - remaining} max={100} />
        {remaining <= 15 && <small className="usage-soft-warning">{zh ? '剩余额度较低' : 'Low remaining allowance'}</small>}
      </>}
      <UsageDeadline label={zh ? '重置' : 'Resets'} value={window.resetsAt ?? window.reset} zh={zh} />
      {prediction.kind === 'prediction' && estimated && start && end && <small>{zh ? '预测触顶时间' : 'Predicted limit time'} · {estimated} ({start} – {end})</small>}
    </div>;
  })}</>;
}
export function BudgetAndBalances({ layer, zh }: { layer: UnifiedUsageSnapshot['l4']; zh: boolean }) {
  const budget = layer.budget?.localBudget, vendor = layer.vendor;
  return <>{budget ? <><p>{zh ? '本月估算 / 限额' : 'Monthly estimate / limit'} · {budget.estimatedSpendUsd ?? '—'} / {budget.effectiveLimitUsd ?? '—'} USD</p>
    {budget.percentUsed != null && <progress aria-label={zh ? '月预算' : 'Monthly budget'} max={100} value={budget.percentUsed} />}
    {layer.warning && <small className="usage-soft-warning">{zh ? '已使用至少 85% 的月预算' : 'At least 85% of monthly budget used'}</small>}</>
    : <p>{usageReason(layer.missingReason, zh)}</p>}
    {vendor?.balances?.map((balance, i) => <p key={i}>{zh ? '官方余额' : 'Official balance'} · {balance.currency ?? (zh ? '币种未知' : 'Unknown currency')} {balance.total}</p>)}
    {vendor?.spend?.map((spend, i) => <p key={i}>{zh ? '官方账单' : 'Official spend'} · {spend.period} · {spend.currency} {spend.amount}</p>)}
    {vendor?.status === 'unavailable' && <small>{usageReason(vendor.missingReason, zh)}</small>}
  </>;
}
export function AccountLayerDetails({ read, zh }: { read: UsageRead; zh: boolean }) {
  return <><UsageReadStatus read={read} zh={zh} />{read.snapshot && <>
    <OfficialWindows layer={read.snapshot.l3} zh={zh} /><BudgetAndBalances layer={read.snapshot.l4} zh={zh} />
  </>}</>;
}
