import type { BotListItem, VaultScopeConstraint } from '@peer-agent/protocol';
import { useCallback, useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';
import { collectPages, useWorkspaceRead } from './workspaceRead';

const globalRules = async () => {
  const result = await clientApi.projectAgentWorkspaceRequest('vault.global_rules.get', {});
  if (!result.ok) throw new Error(result.code);
  return result;
};
const templates = () =>
  collectPages((cursor) => clientApi.projectAgentWorkspaceRequest('vault.templates.list', { cursor }));
function scopeLabel(scope: VaultScopeConstraint, zh: boolean) {
  switch (scope.kind) {
    case 'page_id':
      return (zh ? '页面' : 'Page') + ' · ' + scope.pageId;
    case 'exact_path':
      return (zh ? '路径' : 'Path') + ' · ' + scope.path;
    case 'subtree':
      return (zh ? '子目录' : 'Subtree') + ' · ' + scope.path;
    case 'repo_identity':
      return (zh ? '仓库' : 'Repository') + ' · ' + scope.repository.path;
    case 'structured_command':
      return [scope.repository.path, scope.command, ...scope.argumentPrefix].join(' · ');
  }
}
export function WorkspaceVault({
  zh,
  ruleId,
  bots,
}: {
  zh: boolean;
  ruleId?: string;
  bots: readonly BotListItem[];
}) {
  const names = new Map(bots.map((bot) => [bot.workspaceId, bot.profile.displayName]));
  const decisions = {
    allow_always: zh ? '始终允许' : 'Always allow',
    deny: zh ? '拒绝' : 'Deny',
    ask_first: zh ? '每次询问' : 'Ask first',
  };
  const [revoked, setRevoked] = useState(Boolean(ruleId));
  const [draft, setDraft] = useState<{ content: string; revision: string }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const global = useWorkspaceRead('global', globalRules, clientApi.onProjectAgentVaultChanged);
  const library = useWorkspaceRead('templates', templates, clientApi.onProjectAgentVaultChanged);
  const ledger = useWorkspaceRead(
    String(revoked),
    useCallback(
      () =>
        collectPages((cursor) =>
          clientApi.projectAgentWorkspaceRequest('vault.rules.list', { includeRevoked: revoked, cursor }),
        ),
      [revoked],
    ),
    clientApi.onProjectAgentVaultChanged,
  );
  useEffect(() => {
    if (ruleId) document.getElementById('vault-rule-' + ruleId)?.scrollIntoView({ block: 'nearest' });
  }, [ledger.data, ruleId]);
  async function write(op: () => Promise<{ ok: true } | { ok: false; code: string }>, saved: () => void) {
    setBusy(true);
    setError('');
    try {
      const result = await op();
      if (!result.ok) throw new Error(result.code);
      saved();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <article className="ws-paper">
      <h2>{zh ? '规则与记忆账本' : 'Vault'}</h2>
      <section>
        <h3>GLOBAL_RULES.md</h3>
        {global.data && (
          <>
            <textarea
              aria-label="GLOBAL_RULES.md"
              rows={7}
              value={draft?.content ?? global.data.content}
              onChange={(e) =>
                setDraft({ revision: draft?.revision ?? global.data!.revision, content: e.target.value })
              }
            />
            <button
              disabled={!draft || busy}
              onClick={() =>
                draft &&
                void write(
                  () =>
                    clientApi.projectAgentWorkspaceRequest('vault.global_rules.set', {
                      content: draft.content,
                      expectedRevision: draft.revision,
                      operationId: crypto.randomUUID(),
                    }),
                  () => {
                    setDraft(undefined);
                    global.refresh();
                  },
                )
              }
            >
              {zh ? '保存规则' : 'Save rules'}
            </button>
          </>
        )}
      </section>
      <section>
        <h3>{zh ? '审批规则' : 'Approval rules'}</h3>
        <label>
          <input type="checkbox" checked={revoked} onChange={(e) => setRevoked(e.target.checked)} />{' '}
          {zh ? '包含已撤销' : 'Include revoked'}
        </label>
        {ledger.data?.map((rule) => (
          <div className="ws-line" key={rule.id} id={'vault-rule-' + rule.id}>
            <span>
              <b>
                {rule.botScope.kind === 'global'
                  ? zh
                    ? '全局'
                    : 'Global'
                  : (names.get(rule.botScope.botId) ?? rule.botScope.botId)}
              </b>{' '}
              · {rule.capability}
              <code>{scopeLabel(rule.scopeConstraint, zh)}</code>
            </span>
            <span>{decisions[rule.decision]}</span>
            {rule.revokedAt ? (
              <small>{zh ? '已撤销' : 'Revoked'}</small>
            ) : (
              <button
                disabled={busy}
                onClick={() =>
                  void write(
                    () =>
                      clientApi.projectAgentWorkspaceRequest('vault.rules.revoke', {
                        ruleId: rule.id,
                        expectedRevision: rule.revision,
                        operationId: crypto.randomUUID(),
                      }),
                    ledger.refresh,
                  )
                }
              >
                {zh ? '撤销' : 'Revoke'}
              </button>
            )}
          </div>
        ))}
        {ledger.data?.length === 0 && <p>{zh ? '暂无审批规则' : 'No approval rules'}</p>}
      </section>
      <section>
        <h3>{zh ? '共享模板' : 'Shared templates'}</h3>
        {library.data?.map((t) => (
          <div className="ws-line" key={t.id}>
            {t.title}
            <small>{t.revision}</small>
          </div>
        ))}
      </section>
      {(error || global.error || ledger.error || library.error) && (
        <p role="alert">{error || global.error || ledger.error || library.error}</p>
      )}
    </article>
  );
}
