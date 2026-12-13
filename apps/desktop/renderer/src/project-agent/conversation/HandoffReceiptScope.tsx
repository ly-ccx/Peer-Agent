import { createContext, useState, type ReactNode } from 'react';
import type { HandoffCardResult } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';

type Receipt = { sessionId: string; cardId: string; result: HandoffCardResult };
export const HandoffReceiptContext = createContext<((receipt: Receipt) => void) | null>(null);

/** The action also invalidates the host snapshot. Keep its confirmation alive
 * outside the retiring row, but never carry a late result into another view. */
export function HandoffReceiptScope({ scope, children, i18n, onOpenWork }: {
  scope: object;
  children: ReactNode;
  i18n: I18nRuntime;
  onOpenWork: (sessionId: string) => void;
}) {
  const [state, setState] = useState<{ scope: object; receipt?: Receipt }>({ scope });
  if (state.scope !== scope) setState({ scope });
  const show = (receipt: Receipt) => setState(current => current.scope === scope ? { scope, receipt } : current);
  const receipt = state.scope === scope ? state.receipt : undefined;
  return <HandoffReceiptContext.Provider value={show}>
    {children}
    {receipt && <section className="bot-handoff" data-status="closed_external" data-card-id={receipt.cardId} role="status">
      <header><span aria-hidden="true" /><time>{i18n.t('projectAgent.handoff.closed_external')}</time>
        {receipt.result.landedRef && <code title={receipt.result.landedRef}>{receipt.result.landedRef}</code>}
        {i18n.t(receipt.result.worktreeCleaned ? 'projectAgent.handoff.cleaned' : 'projectAgent.handoff.retained')}
        <button type="button" onClick={() => onOpenWork(receipt.sessionId)}>{i18n.t('projectAgent.handoff.view')}</button>
        <button type="button" className="bot-handoff-close" aria-label={i18n.t('projectAgent.drawer.close')}
          onClick={() => setState({ scope })}><PeerIcon name="close" size={16} /></button>
      </header>
    </section>}
  </HandoffReceiptContext.Provider>;
}
