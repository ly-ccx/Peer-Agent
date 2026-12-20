import { PeerIcon } from '../../ui/icons';
import { Switch } from '../../ui/boolean-controls/Switch';
import { MotionDetails } from '../../app/components/MotionDetails';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { VaultApprovalRule } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { vaultScopeLabel } from './vaultScopeLabel';
import { collectPages, useWorkspaceRead } from './workspaceRead';

function describeOperation(capability: string, zh: boolean) {
  const actions: Record<string, [string, string]> = {
    read: ['读取内容', 'Read content'], observe: ['查看内容', 'Observe content'],
    update: ['更新内容', 'Update content'], write: ['写入内容', 'Write content'],
    exec: ['执行命令', 'Run commands'], create: ['创建内容', 'Create content'],
    search: ['搜索', 'Search'], delete: ['删除内容', 'Delete content'],
  };
  const action = actions[capability.split('.').at(-1) ?? ''];
  return action ? action[zh ? 0 : 1] : (zh ? '调用此能力' : 'Use this capability');
}

export function ApprovalRules({ zh, workspaceId, ruleId, names }: {
  zh: boolean;
  workspaceId?: string;
  ruleId?: string;
  names?: ReadonlyMap<string, string>;
}) {
  const [revoked, setRevoked] = useState(Boolean(ruleId));
  const busy = useRef(false);
  const historyFilter = useRef<HTMLLabelElement>(null);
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
    if (row && !workspaceId) {
      located.current = ruleId;
      row.scrollIntoView({ block: 'nearest', behavior: 'instant' });
    }
  }, [ledger.data, ruleId, workspaceId]);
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
        historyFilter.current?.querySelector('button')?.focus({ preventScroll: true });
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
      <header className="ws-approval-heading">
        <div>
          {workspaceId
            ? <h3>{zh ? '当前机器人长期批准' : 'This bot’s standing approvals'}{ledger.data ? ` · ${ledger.data.length}` : ''}</h3>
            : <>
              <h2>{zh ? '已记住的长期授权' : 'Remembered standing approvals'}</h2>
              <p>{zh ? '撤销后，后续操作将按当前权限规则重新评估。' : 'After revocation, future actions are evaluated under the current permission rules.'}</p>
            </>}
        </div>
        <label ref={historyFilter} className="ws-approval-filter">
          {zh ? '显示已撤销' : 'Show revoked'}
          <Switch aria-label={zh ? '显示已撤销' : 'Show revoked'} checked={revoked} onCheckedChange={setRevoked} />
        </label>
      </header>
      {ledger.data?.map(rule => (
        <div className="ws-line" key={rule.id} id={workspaceId ? undefined : 'vault-rule-' + rule.id}
          data-located={!workspaceId && ruleId === rule.id ? true : undefined}>
          <div>
            <div className="ws-approval-identity">
              <b>{rule.botScope.kind === 'global' ? (zh ? '所有机器人' : 'All bots') : names?.get(rule.botScope.botId) ?? (zh ? '项目机器人' : 'Project bot')}</b>
              <span>{' · '}{describeOperation(rule.capability, zh)}</span>
            </div>
            <div className="ws-approval-scope">
              {vaultScopeLabel(rule.scopeConstraint, zh) ?? (zh ? '指定范围' : 'Specified scope')}
              {' · '}{decisions[rule.decision]}
              {' · '}{zh ? `命中 ${rule.matchCount} 次` : `${rule.matchCount} matches`}
            </div>
            <MotionDetails><summary><PeerIcon name="chevronRight" size={14} />{zh ? '规则详情' : 'Rule details'}</summary>
              <code>{rule.capability} · {rule.botScope.kind === 'bot' && rule.botScope.botId} · {rule.id}</code>
            </MotionDetails>
          </div>
          {rule.revokedAt ? <span className="settings-inline-status">{zh ? '已撤销' : 'Revoked'}</span>
            : <button type="button" className="ui-button is-ghost ws-approval-revoke" aria-disabled={pending}
                onClick={event => void revoke(rule, event.currentTarget)}>{zh ? '撤销授权' : 'Revoke approval'}</button>}
        </div>
      ))}
      {ledger.data?.length === 0 && <p className={workspaceId ? undefined : 'settings-flat-callout'}>{zh ? '暂无已记住的长期授权。对话中授予的长期授权会出现在这里。' : 'No standing approvals yet. Standing approvals granted from chats will appear here.'}</p>}
      {!ledger.data && !ledger.error && <p role="status">{zh ? '读取中…' : 'Loading…'}</p>}
      {(error || ledger.error) && <p role="alert">{error || ledger.error}</p>}
      {ledger.error && <button type="button" className="ui-button" onClick={ledger.refresh}>{zh ? '重试' : 'Retry'}</button>}
    </section>
  );
}
