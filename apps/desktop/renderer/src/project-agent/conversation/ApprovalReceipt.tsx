import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { directActionForCapability, directActionTitle } from '../state/botDirectSteps';
import type { BotChatCard } from '../state/botConversationState';

const stateKeys: Readonly<Record<string, TranslationKey>> = {
  approved: 'projectAgent.chat.approvalReceipt.approved',
  denied: 'projectAgent.chat.approvalReceipt.denied',
  cancelled: 'projectAgent.chat.approvalReceipt.cancelled',
  expired: 'projectAgent.chat.approvalReceipt.expired',
};

export function ApprovalReceipt({ card, i18n, notice, planTitle }: {
  readonly card: BotChatCard;
  readonly i18n: I18nRuntime;
  readonly notice?: TranslationKey;
  readonly planTitle?: string;
}) {
  const state = stateKeys[card.resolution?.state ?? ''] ?? 'projectAgent.chat.approvalReceipt.closed';
  const direct = Boolean(card.refs?.toolCallId && card.refs.turnId && !card.refs.sessionId);
  const capability = card.refs?.capabilityId ?? '';
  const description = direct ? directActionTitle(directActionForCapability(capability), i18n) : planTitle ?? card.content;
  const heading = <>
    <PeerIcon name="history" size={14} />
    <span className="bot-approval-receipt-copy">
      <strong>{i18n.t(card.kind === 'plan_approval' ? 'projectAgent.chat.planDecisionRecord' : 'projectAgent.chat.approvalReceipt.title')}</strong>
      {description ? <span className="bot-approval-receipt-excerpt">{description}</span> : null}
    </span>
    <span className="bot-approval-receipt-state">{i18n.t(state)}</span>
  </>;
  return <section className="bot-card bot-approval-receipt is-resolved" data-card-id={card.cardId}>
    {description || notice ? <details>
      <summary>{heading}<PeerIcon name="chevronRight" size={13} /></summary>
      <div className="bot-approval-receipt-content">
        {notice ? <p>{i18n.t(notice)}</p> : null}
        {direct ? (capability ? <pre>{capability}</pre> : null) : description ? <pre>{description}</pre> : null}
      </div>
    </details> : <div className="bot-approval-receipt-summary">{heading}</div>}
  </section>;
}
