import { currentReceipt } from '../state/needsYouSummary';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterCandidateReviewReceipt } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';

export function MatterCandidateReviewCard({ receipt, i18n, onOpen, matter }: {
  matter?: import('@peer-agent/protocol').MatterSummary;
  receipt: MatterCandidateReviewReceipt;
  i18n: I18nRuntime;
  onOpen?: (target: MatterTarget) => void;
}) {
  const { matterId, number, title, disposition } = receipt;
  const current = currentReceipt(receipt, matter);
  const label = disposition === 'needs_owner_decision' ? 'projectAgent.matterReview.needsDecision'
    : disposition === 'review_failed' ? 'projectAgent.matterReview.failed'
    : 'projectAgent.matterReview.awaitingConfirmation';
  const facts = [
    receipt.verification === 'passed' ? i18n.t('projectAgent.matterReview.verified') : '',
    receipt.changedFileCount ? i18n.t('projectAgent.matterReview.changedFiles', { count: receipt.changedFileCount }) : '',
    receipt.reportBytes ? i18n.t('projectAgent.matterReview.reportSize', { size: (receipt.reportBytes / 1024).toFixed(1) }) : '',
    current?.[1],
  ].filter(Boolean);
  const heading = `${current?.[0] ?? i18n.t(label)} · #${number} ${title}`;
  return <article className="matter-candidate-receipt" data-disposition={current ? matter?.candidateReview?.phase : disposition} data-matter-candidate-receipt={matterId}>
    <header>
      <strong title={heading}><span className="matter-candidate-receipt-dot" aria-hidden="true" />{heading}</strong>
      {onOpen ? <button type="button" className="matter-text-button" onClick={() => onOpen({ matterId, number, title, dossier: 'report' })}>
        {i18n.t('projectAgent.matterReview.view')} <PeerIcon name="chevronRight" size={12} />
      </button> : null}
    </header>
    {facts.length ? <p className="matter-candidate-receipt-facts">{facts.join(' · ')}</p> : null}
    {!current && (receipt.leadSummary || receipt.reasonCode) ? <p className="matter-candidate-receipt-excerpt">{receipt.leadSummary || i18n.t('projectAgent.matterReview.failed')}</p> : null}
    {!current && receipt.decisionOptions?.length ? <p className="matter-candidate-receipt-facts">{receipt.decisionOptions.join(' · ')}</p> : null}
    {receipt.mainTreeDirty ? <p className="matter-candidate-receipt-facts">{i18n.t('projectAgent.matterReview.dirtyAtDispatch')}</p> : null}
    {!current && disposition !== 'review_failed' ? <p className="matter-candidate-receipt-hint">{i18n.t('projectAgent.matterReview.receiptHint')}</p> : null}
  </article>;
}
