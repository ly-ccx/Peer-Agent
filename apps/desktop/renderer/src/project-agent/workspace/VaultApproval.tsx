import { createContext, useCallback, useContext, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotApprovalDecision } from '@peer-agent/protocol';
import { collectPages, useWorkspaceRead } from './workspaceRead';
import { clientApi } from '../../clientApi';
import type { BotChatCard } from '../state/botConversationState';
import { browserApprovalReview, DirectApprovalReview } from '../conversation/DirectApprovalReview';
import { approvalCardReceipt } from '../state/cardDecisionReceipt';
import { vaultScopeLabel } from './vaultScopeLabel';
import { readBotCards } from '../state/botConversationState';

export const OpenVault = createContext<(id: string) => void>(() => {});
export function VaultApproval({
  card,
  workspaceId,
  i18n,
  ready,
}: {
  card: BotChatCard;
  workspaceId: string;
  i18n: I18nRuntime;
  ready: boolean;
}) {
  const zh = i18n.locale.startsWith('zh');
  const browser = browserApprovalReview(card.approvalReview, card.refs?.capabilityId ?? card.content);
  const scope = vaultScopeLabel(card.ruleScope, zh);
  const [receipt, setReceipt] = useState<{ state: string; ruleId?: string }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const pending = useRef<{ choice: BotApprovalDecision; operationId: string } | null>(null);
  const locked = useRef(false);
  const vault = useContext(OpenVault);
  const { approvalId, conversationId } = card.refs ?? {};
  async function decide(choice: BotApprovalDecision) {
    if (
      !approvalId ||
      !conversationId ||
      !card.allowedDecisions?.includes(choice) ||
      card.policyRevision == null ||
      locked.current
    )
      return;
    if (pending.current && pending.current.choice !== choice) return;
    locked.current = true;
    setBusy(true);
    setError('');
    pending.current ??= { choice, operationId: crypto.randomUUID() };
    try {
      const observed = await clientApi.projectAgentListApprovals({
        workspaceId,
        conversationId,
        directTurn: true,
      });
      const live =
        observed.ok &&
        readBotCards(observed.directCards).find(
          (c) => c.refs?.approvalId === approvalId && c.refs?.conversationId === conversationId,
        );
      if (
        !live ||
        live.policyRevision !== card.policyRevision ||
        live.approvalReview !== card.approvalReview ||
        live.ruleScope !== card.ruleScope ||
        !live.allowedDecisions?.includes(choice)
      )
        throw new Error('APPROVAL_CHANGED');
      const result = await clientApi.projectAgentDecideApproval({
        workspaceId,
        approvalId,
        decision: choice,
        operationId: pending.current.operationId,
        expectedPolicyRevision: card.policyRevision,
      });
      if (!result.ok) {
        pending.current = null;
        if (result.code === 'FILE_SELECTION_CANCELLED') return;
        throw new Error(result.code);
      }
      const actual = approvalCardReceipt(workspaceId, card, result);
      if (result.ruleId || actual?.resolution)
        setReceipt({ state: actual?.resolution?.state ?? 'approved', ruleId: result.ruleId });
      else throw new Error('AWAITING_DECISION_RECEIPT');
    } catch (e) {
      setError(String(e));
    } finally {
      locked.current = false;
      setBusy(false);
    }
  }
  if (receipt || card.resolvedState === 'resolved') {
    const state = receipt?.state ?? card.resolution?.state;
    const ruleId = receipt?.ruleId;
    const status = state === 'approved'
      ? ruleId ? (zh ? '已允许（长期规则）' : 'Allowed by a standing rule') : i18n.t('projectAgent.chat.approvalReceipt.approved')
      : state === 'denied' ? i18n.t('projectAgent.chat.approvalReceipt.denied')
      : state === 'revoked' ? (zh ? '已撤销' : 'Revoked')
      : state === 'expired' ? i18n.t('projectAgent.chat.approvalReceipt.expired')
      : state === 'cancelled' ? i18n.t('projectAgent.chat.approvalReceipt.cancelled')
      : i18n.t('projectAgent.chat.approvalReceipt.closed');
    return (
      <div className="ws-line" role="status">
        <span><strong>{status}</strong>{scope ? <small>{i18n.t('workspace.approval.scope', { scope })}</small> : null}</span>
        {ruleId ? <button type="button" onClick={() => vault(ruleId)}>{i18n.t('workspace.approval.openRule')}</button>
          : state === 'approved' && approvalId ? <ApprovalRuleLink workspaceId={workspaceId} approvalId={approvalId} zh={zh} /> : null}
      </div>
    );
  }
  return (
    <section className="bot-card bot-direct-approval" aria-busy={busy} data-card-id={card.cardId}>
      <DirectApprovalReview
        raw={card.approvalReview ?? ''}
        capability={card.refs?.capabilityId ?? card.content}
        i18n={i18n}
        onceOnly={!card.allowedDecisions?.includes('allow_always')}
      />
      {scope && <small className="ws-approval-scope">{i18n.t('workspace.approval.scope', { scope })}</small>}
      <div className="ws-actions">
        {(['allow_once', 'allow_always', 'deny'] as const).filter(choice => card.allowedDecisions?.includes(choice)).map((choice) => (
          <button
            key={choice}
            data-decision={choice}
            disabled={
              !ready ||
              busy ||
              (!!pending.current && pending.current.choice !== choice)
            }
            title={choice === 'allow_always' ? card.ruleBlockedReason : undefined}
            onClick={() => void decide(choice)}
          >
            {choice === 'allow_once' && browser?.upload
              ? (zh ? '选择文件并允许本次' : 'Choose file and allow once')
                : i18n.t(`workspace.approval.${choice}`)}
          </button>
        ))}
      </div>
      {busy && <small role="status">{zh ? '正在提交' : 'Submitting'}</small>}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}

export function ApprovalRuleLink({
  workspaceId,
  approvalId,
  zh,
}: {
  workspaceId: string;
  approvalId: string;
  zh: boolean;
}) {
  const vault = useContext(OpenVault);
  const read = useCallback(async () => {
    const rules = await collectPages((cursor) =>
      clientApi.projectAgentWorkspaceRequest('vault.rules.list', {
        botScope: { kind: 'bot', botId: workspaceId },
        includeRevoked: true,
        cursor,
      }),
    );
    return rules.find((rule) => rule.source.kind === 'approval' && rule.source.approvalId === approvalId);
  }, [workspaceId, approvalId]);
  const state = useWorkspaceRead(workspaceId + ':' + approvalId, read, clientApi.onProjectAgentVaultChanged);
  return state.data ? (
    <button className="matter-text-button" onClick={() => vault(state.data!.id)}>
      {state.data.revokedAt
        ? zh
          ? '已撤销 · 查看规则'
          : 'Revoked · View rule'
        : zh
          ? '查看授权'
          : 'View permission'}
    </button>
  ) : null;
}
