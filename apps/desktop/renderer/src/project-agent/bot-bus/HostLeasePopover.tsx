import { useRef, useState, type RefObject } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotBusLease } from '@peer-agent/protocol';
import { Overlay } from '../../app/components/Overlay';
import { botBusApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { BusMuteSetting } from './BusMuteSetting';
import { busRequest } from './botBusState';
import { botName, busError, leaseRemaining, leaseResource, type BotNames } from './presentation';

export function HostLeasePopover({ id, anchor, trigger, leases, i18n, names, error, now, reload, onClose, onOpenTimeline }: {
  readonly id: string;
  readonly anchor: HTMLElement;
  readonly trigger: RefObject<HTMLButtonElement | null>;
  readonly leases: readonly BotBusLease[];
  readonly i18n: I18nRuntime;
  readonly names: BotNames;
  readonly error: string | null;
  readonly now: number;
  readonly reload: () => Promise<void>;
  readonly onClose: () => void;
  readonly onOpenTimeline: () => void;
}) {
  const [confirm, setConfirm] = useState<string | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [failure, setFailure] = useState<{ id: string; message: string } | null>(null);
  const buttons = useRef(new Map<string, HTMLButtonElement>());
  const refreshButton = useRef<HTMLButtonElement>(null);
  const jump = useRef(false);

  function cancel() {
    const previouslyConfirmed = confirm;
    setConfirm(null);
    if (previouslyConfirmed) buttons.current.get(previouslyConfirmed)?.focus({ preventScroll: true });
  }

  async function release(lease: BotBusLease) {
    if (pending) return;
    setPending(lease.id);
    setFailure(null);
    const result = await busRequest(() => botBusApi.forceRelease({ leaseId: lease.id, fencingToken: lease.token }));
    if (!result.ok || !result.released) {
      setFailure({ id: lease.id, message: !result.ok ? busError(result.code, i18n) : i18n.t('hostLease.releaseRejected') });
    }
    await reload();
    setPending(null);
    setConfirm(null);
    if (document.activeElement === document.body) refreshButton.current?.focus({ preventScroll: true });
  }

  return <Overlay id={id} anchor={anchor} restoreFocusRef={trigger} panelClassName="bot-bus-lease-popover" ariaLabel={i18n.t('hostLease.title')}
    onEscape={() => { if (!confirm || pending) return false; cancel(); return true; }}
    onClose={() => { onClose(); if (jump.current) onOpenTimeline(); }}>
    {({ requestClose }) => <>
      <header className="bot-bus-panel-header">
        <strong>{i18n.t('hostLease.title')}</strong>
        <button ref={refreshButton} type="button" className="bot-bus-action" aria-label={i18n.t('hostLease.refresh')}
          onClick={() => void reload()}><PeerIcon name="refresh" size={14} /></button>
        <button type="button" className="bot-bus-action" aria-label={i18n.t('hostLease.close')}
          onClick={requestClose}><PeerIcon name="close" size={14} /></button>
      </header>
      {error && <p role="status" className="bot-bus-status">{busError(error, i18n)}</p>}
      <div className="bot-bus-lease-cards">
        {leases.length === 0 && <p className="bot-bus-status">{i18n.t('hostLease.empty')}</p>}
        {leases.map(lease => {
          const confirming = confirm === lease.id;
          return <section className="bot-bus-lease-card" key={lease.id}>
            <div className="bot-bus-card-line">
              <span className="bot-bus-lease-dot" data-state={lease.state} aria-hidden="true" />
              <strong>{leaseResource(lease.resource, i18n)}</strong>
              <span className="bot-bus-lease-state" data-state={lease.state}>{i18n.t(`hostLease.${lease.state}`)}</span>
              <time className="bot-bus-time">{leaseRemaining(lease, now)}</time>
            </div>
            <p className="bot-bus-meta">{botName(lease.holder, names)} · {i18n.t('hostLease.token', { token: lease.token })}</p>
            <div className="bot-bus-card-actions">
              {confirming && <button type="button" className="bot-bus-action" disabled={Boolean(pending)} onClick={cancel}>{i18n.t('hostLease.cancel')}</button>}
              <button type="button" className="bot-bus-danger-btn" disabled={Boolean(error || pending)}
                ref={node => { if (node) buttons.current.set(lease.id, node); else buttons.current.delete(lease.id); }}
                onClick={() => {
                  if (confirming) void release(lease);
                  else setConfirm(lease.id);
                }}>
                {pending === lease.id ? i18n.t('hostLease.releasing') : i18n.t(confirming ? 'hostLease.confirm' : 'hostLease.release')}
              </button>
            </div>
            {failure?.id === lease.id && <p className="bot-bus-error" role="alert">{failure.message}</p>}
          </section>;
        })}
        {failure && !leases.some(lease => lease.id === failure.id) && <p className="bot-bus-error" role="alert">{failure.message}</p>}
      </div>
      <footer className="bot-bus-popover-footer">
        <BusMuteSetting i18n={i18n} variant="popover" />
        <button type="button" className="bot-bus-action bot-bus-open-timeline"
          onClick={() => { jump.current = true; requestClose(); }}>
          {i18n.t('hostLease.openTimeline')} <PeerIcon name="arrowRight" size={14} />
        </button>
      </footer>
    </>}
  </Overlay>;
}
