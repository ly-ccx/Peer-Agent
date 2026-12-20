import { FrozenExecutorBadge } from '../ExecutorIcon';
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { approvalPresentation } from './approvalPresentation';
import type { BotChatCard } from '../state/botConversationState';

const stateKeys: Readonly<Record<string, TranslationKey>> = {
  approved: 'projectAgent.chat.approvalReceipt.approved',
  denied: 'projectAgent.chat.approvalReceipt.denied',
  cancelled: 'projectAgent.chat.approvalReceipt.cancelled',
  expired: 'projectAgent.chat.approvalReceipt.expired',
};

export function ApprovalReceipt({ card, i18n, notice, planTitle, status, once, detail }: {
  readonly card: BotChatCard;
  readonly i18n: I18nRuntime;
  readonly notice?: TranslationKey;
  readonly planTitle?: string;
  readonly status?: string;
  readonly once?: boolean;
  readonly detail?: string;
}) {
  const state = card.resolution?.state ?? '';
  const zh = i18n.locale.startsWith('zh');
  const capability = card.refs?.capabilityId ?? '';
  const plan = card.kind === 'plan_approval';
  const review = !plan && capability ? approvalPresentation(capability, card.approvalReview ?? '', i18n) : null;
  const description = review?.title || planTitle || card.content || i18n.t('projectAgent.chat.approvalReceipt.title');
  const standingRule = card.refs?.decisionReason === 'local_user_allowed_always';
  const direct = Boolean(card.refs?.toolCallId && card.refs.turnId && !card.refs.sessionId);
  const settled = status || (state === 'approved' && standingRule
    ? (zh ? '已允许（长期规则）' : 'Allowed by a standing rule')
    : state === 'approved' && (once || direct) ? (zh ? '已允许这一次' : 'Allowed once')
    : i18n.t(stateKeys[state] ?? 'projectAgent.chat.approvalReceipt.closed'));
  const information = detail || (card.approvalReview ? review?.parameters : card.content || review?.parameters);
  const heading = <>
    <span className="bot-approval-receipt-icon" data-state={state}>
      <PeerIcon name={state === 'approved' ? 'check' : state === 'denied' ? 'close' : 'history'} size={12} />
    </span>
    <FrozenExecutorBadge identity={card.runtimeIdentity} />
    <strong className="bot-approval-receipt-state">{settled}</strong>
    <span aria-hidden="true">·</span>
    <span className="bot-approval-receipt-excerpt">
      {plan ? i18n.t('projectAgent.chat.planDecisionRecord') + ' · ' : ''}{description}
    </span>
  </>;
  return <section className="bot-card bot-approval-receipt is-resolved" data-card-id={card.cardId}>
    {information || notice ? <details>
      <summary>{heading}<PeerIcon name="chevronRight" size={12} /></summary>
      <div className="bot-approval-receipt-content">
        {notice && <p>{i18n.t(notice)}</p>}
        {information && <pre>{information}</pre>}
        {detail && review?.parameters && <pre>{review.parameters}</pre>}
      </div>
    </details> : <div className="bot-approval-receipt-summary">{heading}</div>}
  </section>;
}
