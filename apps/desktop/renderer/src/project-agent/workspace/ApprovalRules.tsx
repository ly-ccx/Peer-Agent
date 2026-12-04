import { Checkbox } from '../../ui/boolean-controls/Checkbox';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { VaultApprovalRule } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { vaultScopeLabel } from './vaultScopeLabel';
import { collectPages, useWorkspaceRead } from './workspaceRead';

export function ApprovalRules({ zh, workspaceId, ruleId, names }: {
  zh: boolean;
  workspaceId?: string;
  ruleId?: string;
  names?: ReadonlyMap<string, string>;
}) {
  const [revoked, setRevoked] = useState(Boolean(ruleId));
  const busy = useRef(false);
  const historyFilter = useRef<HTMLInputElement>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const located = useRef<string | undefined>(undefined);
  const ledger = useWorkspaceRead(
    JSON.stringify([workspaceId, revoked]),
    useCallback(() => collectPages(cursor => clientApi.projectAgentWorkspaceRequest('vault.rules.list', {
      ...(workspaceId ? { botScope: { kind: 'bot', botId: workspaceId } } : {}),
      includeRevoked: revoked,
      cursor,
    })), [workspaceId, revoked]),
    clientApi.onProjectAgentVaultChanged,
  );
  useEffect(() => {
    if (!ruleId || located.current === ruleId) return;
    const row = document.getElementById('vault-rule-' + ruleId);
    if (row) {
      located.current = ruleId;
      row.scrollIntoView({ block: 'nearest' });
    }
  }, [ledger.data, ruleId]);
  async function revoke(rule: VaultApprovalRule, trigger: HTMLButtonElement) {
    if (busy.current) return;
    busy.current = true;
    setPending(true);
    setError('');
    try {
      const result = await clientApi.projectAgentWorkspaceRequest('vault.rules.revoke', {
        ruleId: rule.id,
        expectedRevision: rule.revision,
        operationId: crypto.randomUUID(),
      });
      if (!result.ok) throw new Error(result.code);
      // The vault notification can remove the revoked row before its receipt arrives.
      if (document.activeElement === trigger || document.activeElement === document.body) {
        historyFilter.current?.focus({ preventScroll: true });
      }
    } catch (e) {
      setError(String(e));
    } finally {
      busy.current = false;
      setPending(false);
      ledger.refresh();
    }
  }
  const decisions = {
    allow_always: zh ? '始终允许' : 'Always allow',
    deny: zh ? '拒绝' : 'Deny',
    ask_first: zh ? '每次询问' : 'Ask first',
  };
  return (
    <section className="ws-approval-rules">
      <h3>{workspaceId
        ? (zh ? '当前机器人长期批准' : 'This bot’s standing approvals')
        : (zh ? '审批规则' : 'Approval rules')}{workspaceId && ledger.data ? ` · ${ledger.data.length}` : ''}</h3>
      <label>
        <Checkbox ref={historyFilter} checked={revoked} onChange={e => setRevoked(e.target.checked)} />{' '}
        {zh ? '包含已撤销' : 'Include revoked'}
      </label>
      {ledger.data?.map(rule => (
        <div className="ws-line" key={rule.id} id={workspaceId ? undefined : 'vault-rule-' + rule.id}>
          <span>
            {!workspaceId && <><b>{rule.botScope.kind === 'global' ? (zh ? '全局' : 'Global')
              : names?.get(rule.botScope.botId) ?? rule.botScope.botId}</b>{' · '}</>}
            {rule.capability}
            <code>{vaultScopeLabel(rule.scopeConstraint, zh)}</code>
          </span>
          <span>{decisions[rule.decision]}</span>
          {rule.revokedAt ? <small>{zh ? '已撤销' : 'Revoked'}</small>
            : <button type="button" aria-disabled={pending} onClick={event => void revoke(rule, event.currentTarget)}>{zh ? '撤销' : 'Revoke'}</button>}
        </div>
      ))}
      {ledger.data?.length === 0 && <p>{zh ? '暂无审批规则' : 'No approval rules'}</p>}
      {!ledger.data && !ledger.error && <p role="status">{zh ? '读取中…' : 'Loading…'}</p>}
      {(error || ledger.error) && <p role="alert">{error || ledger.error}</p>}
      {ledger.error && <button type="button" onClick={ledger.refresh}>{zh ? '重试' : 'Retry'}</button>}
    </section>
  );
}
