import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterRunFailureReceipt } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';
import { matterFailureCopy } from '../state/matterFailurePresentation';

export function MatterFailureReceipt({ receipt, i18n, onOpen }: {
  receipt: MatterRunFailureReceipt;
  i18n: I18nRuntime;
  onOpen?: (target: MatterTarget) => void;
}) {
  const copy = matterFailureCopy(i18n, receipt, receipt.transition, 'receipt');
  const { matterId, number, title } = receipt;
  return <article className="matter-failure-receipt" data-matter-failure-receipt={matterId}>
    <strong className="matter-callout-title"><PeerIcon name="warning" size={14} />{copy.title}</strong>
    <span className="matter-callout-desc">{copy.reason}</span>
    {onOpen ? <button type="button" className="matter-text-button" onClick={() => onOpen({ matterId, number, title })}>
      {i18n.t('projectAgent.matterFailure.openMatter')} #{number} · {title} <PeerIcon name="chevronRight" size={12} />
    </button> : <span className="matter-callout-desc">#{number} · {title}</span>}
  </article>;
}
