import type { ReactNode } from 'react';
import { PeerIcon } from '../../ui/icons/PeerIcon';

/** Quota-card secondary row: status dot, status copy, and reset countdown share one center line. */
export function QuotaCardMeta({ status, reset, resetTitle, trailing }: {
  readonly status: string;
  readonly reset?: string;
  readonly resetTitle?: string;
  readonly trailing?: ReactNode;
}) {
  return (
    <div className="usage-quota-item-status">
      <strong className="usage-quota-state">
        <i data-quota-meta="statusDot" aria-hidden="true" />
        <span data-quota-meta="statusText">{status}</span>
      </strong>
      {reset ? (
        <span className="usage-quota-reset" title={resetTitle}>
          <PeerIcon name="clock" size={12} strokeWidth={1.5} data-quota-meta="resetIconSvg" />
          <span data-quota-meta="resetTimeText">{reset}</span>
        </span>
      ) : null}
      {trailing}
    </div>
  );
}
