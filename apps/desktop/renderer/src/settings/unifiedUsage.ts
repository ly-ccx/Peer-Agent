import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { UnifiedUsageQuery, UnifiedUsageSnapshot } from '@peer-agent/protocol';
import { clientApi } from '../clientApi';
import { readSettledUsageSnapshot, waitForUsageRefresh } from './usageRefresh';

export type LocalUsageLog = NonNullable<UnifiedUsageQuery['localLogs']>[number];
export const LOCAL_USAGE_LOGS = ['codex', 'claude_code', 'antigravity'] as const satisfies readonly LocalUsageLog[];
const optInKey = 'peer.usage.local-logs';
const optInEvent = 'peer-usage-local-logs-changed';

function readOptInValue() {
  try { return localStorage.getItem(optInKey) ?? '[]'; } catch { return '[]'; }
}

function parseLocalUsageLogs(value: string): LocalUsageLog[] {
  try {
    const parsed: unknown = JSON.parse(value);
    return Array.isArray(parsed) ? LOCAL_USAGE_LOGS.filter(log => parsed.includes(log)) : [];
  } catch {
    return [];
  }
}

export function readLocalUsageLogsOptIn(): LocalUsageLog[] {
  return parseLocalUsageLogs(readOptInValue());
}

export function writeLocalUsageLogsOptIn(logs: readonly LocalUsageLog[]): boolean {
  try {
    localStorage.setItem(optInKey, JSON.stringify(LOCAL_USAGE_LOGS.filter(log => logs.includes(log))));
  } catch {
    return false;
  }
  window.dispatchEvent(new Event(optInEvent));
  return true;
}

function subscribeLocalUsageLogs(onChange: () => void) {
  const storage = (event: StorageEvent) => {
    if (event.key === optInKey || event.key === null) onChange();
  };
  window.addEventListener(optInEvent, onChange);
  window.addEventListener('storage', storage);
  return () => {
    window.removeEventListener(optInEvent, onChange);
    window.removeEventListener('storage', storage);
  };
}

export function useLocalUsageLogsOptIn() {
  const value = useSyncExternalStore(subscribeLocalUsageLogs, readOptInValue, () => '[]');
  return parseLocalUsageLogs(value);
}

export interface UsageRead {
  snapshot?: UnifiedUsageSnapshot;
  stale?: boolean;
  loading?: boolean;
  error?: string;
}

/** Each reader is scoped to the selected filters and the Desktop account generation. */
export function useUnifiedUsage(query: UnifiedUsageQuery, accountRevision = '', enabled = true, refreshSequence = 0): { read: UsageRead; load: (official?: boolean) => Promise<void> } {
  const identity = JSON.stringify([query, accountRevision]);
  const [result, setResult] = useState<UsageRead & { identity: string }>({ identity });
  const sequence = useRef(0);
  const flight = useRef<AbortController | undefined>(undefined);
  const lastSnapshot = useRef<{ identity: string; snapshot: UnifiedUsageSnapshot } | undefined>(undefined);
  const load = useCallback(async (official = false) => {
    flight.current?.abort();
    const controller = new AbortController();
    flight.current = controller;
    const ticket = ++sequence.current;
    const [params] = JSON.parse(identity) as [UnifiedUsageQuery, string];
    const current = () => sequence.current === ticket && !controller.signal.aborted;
    setResult(previous => ({ ...(previous.identity === identity ? previous : {}), identity, loading: true }));
    try {
      await readSettledUsageSnapshot(query => clientApi.usageGetSnapshot(query), params, official, {
        isCurrent: current,
        wait: ms => waitForUsageRefresh(ms, controller.signal),
        publish: (snapshot, settled) => {
          if (!current()) return;
          lastSnapshot.current = { identity, snapshot };
          setResult(settled ? { identity, snapshot } : { identity, snapshot, loading: true });
        },
      });
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      if (sequence.current !== ticket) return;
      const offline = /peer_core_not_ready|disconnected|(?:connection|transport) closed|Peer Core (?:stdio|daemon|RPC|client).*?(?:exit|closed|timeout|not ready|failed to become ready)|ECONN(?:REFUSED|RESET)|EPIPE/i.test(msg);
      const previous = lastSnapshot.current;
      if (!offline) lastSnapshot.current = undefined;
      setResult(offline && previous?.identity === identity
        ? { identity, snapshot: previous.snapshot, stale: true, error: msg }
        : { identity, error: msg });
    }
  }, [identity]);
  useEffect(() => {
    if (enabled) void load(refreshSequence > 0);
    return () => {
      sequence.current += 1;
      flight.current?.abort();
    };
  }, [load, enabled, refreshSequence]);
  return { read: result.identity === identity ? result : {}, load };
}
export function usageReason(code: string | undefined, zh: boolean) {
  const reasons: Record<string, [string, string]> = {
    refresh_not_requested: ['尚未请求刷新', 'Refresh has not been requested'],
    channel_required: ['请选择具体渠道查看预算与官方余额', 'Select a channel to view its budget and balances'],
    account_changed: ['账号代次已变更，请刷新', 'The account changed. Refresh to update'],
    account_unverified: ['尚未核实当前账号', 'The current account is unverified'],
    subscription_unavailable: ['当前渠道无可用官方订阅配额', 'Official subscription quota is unavailable for this channel'],
    endpoint_not_supported: ['该渠道无已接入的官方额度接口', 'No official quota endpoint is connected for this channel'],
    cash_balance_not_provided: ['官方额度接口不提供现金余额', 'The official quota endpoint does not report a cash balance'],
    source_unavailable: ['数据来源不可用', 'Observation source unavailable'],
  };
  return reasons[code ?? '']?.[zh ? 0 : 1] ?? code ?? (zh ? '暂无观测' : 'No observation');
}
export function observationTime(value: unknown, zh: boolean) {
  if (typeof value !== 'number' && typeof value !== 'string') return '';
  const date = new Date(typeof value === 'number' ? value * 1000 : value);
  return Number.isNaN(date.getTime()) ? '' : date.toLocaleString(zh ? 'zh-CN' : 'en-US');
}
