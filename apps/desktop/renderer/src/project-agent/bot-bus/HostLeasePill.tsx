import { useEffect, useId, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { HostLeasePopover } from './HostLeasePopover';
import { botName, leaseRemaining, leaseResource, type BotNames } from './presentation';
import { useBotBusState, useBusRefresh } from './useBotBusState';
import '../styles/bot-bus.css';

function useLeaseClock(active: boolean) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!active) return;
    let timer: ReturnType<typeof setInterval> | undefined;
    const sync = () => {
      clearInterval(timer);
      if (document.visibilityState !== 'visible') return;
      setNow(Date.now());
      timer = setInterval(() => setNow(Date.now()), 1000);
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', sync);
    };
  }, [active]);
  return now;
}

export function HostLeasePill({ i18n, names, onOpenTimeline }: {
  readonly i18n: I18nRuntime;
  readonly names: BotNames;
  readonly onOpenTimeline: (trigger: HTMLButtonElement) => void;
}) {
  const { snapshot, error, reload } = useBotBusState();
  const [open, setOpen] = useState(false);
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const anchor = useRef<HTMLSpanElement>(null);
  const leases = snapshot?.leases ?? [];
  const lease = leases[0];
  const muted = snapshot?.mutes.includes('*') ?? false;
  const now = useLeaseClock(Boolean(lease) && !error);
  useBusRefresh(open || Boolean(lease), reload);
  useEffect(() => {
    if (!lease && !muted) setOpen(false);
  }, [lease, muted]);
  if (!lease && !muted) return null;

  const resource = lease && leaseResource(lease.resource, i18n);
  const holder = lease && botName(lease.holder, names);
  const label = !lease ? i18n.t('projectAgent.bus.muted')
    : lease.state === 'draining' ? `${resource} · ${i18n.t('hostLease.draining')} · ${holder}`
      : `${resource} · ${holder} · ${i18n.t('hostLease.remaining', { time: leaseRemaining(lease, now) })}`;
  return <div className="bot-bus-lease-anchor">
    <span ref={anchor} className="bot-bus-lease-edge" aria-hidden="true" />
    <button ref={trigger} className="bot-bus-lease-pill" type="button" aria-haspopup="dialog"
      aria-expanded={open} aria-controls={open ? id : undefined} title={label}
      onClick={() => { setOpen(!open); if (!open) void reload(); }}>
      {lease ? <span className="bot-bus-lease-dot" data-state={lease.state} aria-hidden="true" />
        : <PeerIcon name="pause" size={12} className="bot-bus-muted-icon" />}
      <span>{label}</span>
      {leases.length > 1 && <span>+{leases.length - 1}</span>}
    </button>
    {open && anchor.current && <HostLeasePopover id={id} anchor={anchor.current} trigger={trigger} leases={leases} i18n={i18n}
      names={names} error={error} now={now} reload={reload} onClose={() => setOpen(false)}
      onOpenTimeline={() => { if (trigger.current) onOpenTimeline(trigger.current); }} />}
  </div>;
}
