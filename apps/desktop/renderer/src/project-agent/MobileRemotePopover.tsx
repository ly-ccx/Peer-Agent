import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { RemoteAccessConfigPatch, RemoteAccessConfirmation, RemoteAccessDevice, RemoteAccessStatus } from '@peer-agent/protocol';
import { clientApi } from '../clientApi';
import { useInteractionLayer } from '../app/hooks/useInteractionLayer';
import { MOBILE_APP_DOWNLOAD_URL, mobileDownloadAffordances } from '../app/components/settings/mobileDownload';
import { MobileDownloadView } from '../app/components/settings/mobileDownloadView';
import { pairingQr, remainingPairingTime } from '../app/components/settings/pairingQr';
import { Switch } from '../ui/boolean-controls/Switch';
import { PeerIcon } from '../ui/icons';
import {
  formatPairingCode,
  pickPendingConfirmation,
  placeMobileRemotePopover,
  remoteStatusSummary,
  sidebarRemoteDot,
  type RemoteSummaryKind,
} from './mobileRemotePopoverState';
import './styles/mobile-remote-popover.css';

type Pairing = { readonly pairingId: string; readonly expiresAtMs: number; readonly drawing: ReturnType<typeof pairingQr>; readonly revision: number };
type Feedback = 'security.conflict' | 'security.writeFailed';
type ConfigPatch = Omit<RemoteAccessConfigPatch, 'expectedRevision'>;

const summaryKey = {
  off: 'mobileRemote.statusOff',
  pending: 'mobileRemote.statusPending',
  lan: 'mobileRemote.statusLan',
  relay: 'mobileRemote.statusRelay',
  online: 'mobileRemote.statusOnline',
} as const;

const channelKey = {
  lan: 'mobileRemote.lan',
  direct: 'mobileRemote.direct',
  relay: 'mobileRemote.relay',
} as const;

function activityText(at: number, now: number, t: I18nRuntime['t'], locale: string) {
  if (at <= 0) return '';
  const delta = Math.max(0, now - at);
  if (delta < 60_000) return t('mobileRemote.justActive');
  if (delta < 3_600_000) return t('mobileRemote.activeMinutes', { count: Math.max(1, Math.round(delta / 60_000)) });
  if (delta < 86_400_000) return t('mobileRemote.activeHours', { count: Math.max(1, Math.round(delta / 3_600_000)) });
  return t('mobileRemote.lastActive', { time: new Date(at).toLocaleString(locale) });
}

function useSidebarMobileRemote(open: boolean) {
  const [status, setStatus] = useState<RemoteAccessStatus>();
  const [devices, setDevices] = useState<readonly RemoteAccessDevice[]>();
  const [readFailed, setReadFailed] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>();
  const [busy, setBusy] = useState(false);
  const [pairing, setPairing] = useState<Pairing>();
  const [now, setNow] = useState(() => Date.now());
  const [acceptedId, setAcceptedId] = useState<string>();
  const [dismissedIds, setDismissedIds] = useState<ReadonlySet<string>>(() => new Set());
  const statusRef = useRef(status);
  const pairingRef = useRef<Pairing | undefined>(undefined);
  const busyRef = useRef(false);
  const mounted = useRef(false);
  const readId = useRef(0);
  const openRef = useRef(open);
  statusRef.current = status;
  openRef.current = open;
  const rememberPairing = (next: Pairing | undefined) => {
    pairingRef.current = next;
    setPairing(next);
  };

  const refresh = useCallback(async () => {
    const id = ++readId.current;
    const [statusResult, deviceResult] = await Promise.allSettled([
      Promise.resolve().then(() => clientApi.remoteAccessStatus()),
      Promise.resolve().then(() => clientApi.remoteAccessListDevices()),
    ]);
    if (!mounted.current || id !== readId.current) return false;
    const nextStatus = statusResult.status === 'fulfilled' ? statusResult.value : undefined;
    const list = deviceResult.status === 'fulfilled' ? deviceResult.value : undefined;
    if (!nextStatus?.ok || !list?.ok || nextStatus.hostId !== list.hostId || nextStatus.revision !== list.revision) {
      setReadFailed(true);
      setStatus(undefined);
      statusRef.current = undefined;
      setDevices(undefined);
      rememberPairing(undefined);
      return false;
    }
    setReadFailed(false);
    setStatus(nextStatus);
    statusRef.current = nextStatus;
    setDevices(list.devices);
    rememberPairing(pairingRef.current && pairingRef.current.revision === nextStatus.revision ? pairingRef.current : undefined);
    return true;
  }, []);

  useEffect(() => {
    mounted.current = true;
    void refresh();
    const onFocus = () => { if (!openRef.current) void refresh(); };
    const onVisible = () => {
      if (document.visibilityState === 'visible' && !openRef.current) void refresh();
    };
    window.addEventListener('focus', onFocus);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      mounted.current = false;
      readId.current += 1;
      window.removeEventListener('focus', onFocus);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [refresh]);

  useEffect(() => {
    // 浮层关闭时不轮询：只在打开期间每秒读一次，关闭时清掉定时器并补一次最新态。
    if (!open) return undefined;
    setNow(Date.now());
    void refresh();
    let reading = false;
    const poll = window.setInterval(() => {
      if (busyRef.current || reading) return;
      reading = true;
      void refresh().finally(() => { reading = false; });
    }, 1_000);
    return () => {
      window.clearInterval(poll);
      void refresh();
    };
  }, [open, refresh]);

  useEffect(() => {
    if (!open || !pairing) return undefined;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [open, pairing]);

  async function act(run: () => Promise<Feedback | undefined>) {
    if (busyRef.current) return undefined;
    busyRef.current = true;
    setBusy(true);
    setFeedback(undefined);
    readId.current += 1;
    try {
      const result = await run();
      if (mounted.current) setFeedback(result);
      return result;
    } catch {
      if (mounted.current) setFeedback('security.writeFailed');
      return 'security.writeFailed' as const;
    } finally {
      busyRef.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  const changeConfig = useCallback(async (patch: ConfigPatch) => {
    const current = statusRef.current;
    if (!current) return false;
    let saved = false;
    await act(async () => {
      const result = await clientApi.remoteAccessSetConfig({ expectedRevision: current.revision, ...patch });
      if (result.ok) {
        saved = true;
        setStatus(result);
        statusRef.current = result;
        if (result.revision !== current.revision) rememberPairing(undefined);
      }
      const refreshed = await refresh();
      if (result.ok) return undefined;
      return result.code === 'REMOTE_ACCESS_CONFLICT' && refreshed ? 'security.conflict' : 'security.writeFailed';
    });
    return saved;
  }, [refresh]);

  const issuePairing = useCallback(async () => {
    const current = statusRef.current;
    if (!current?.enabled) return false;
    let issued = false;
    await act(async () => {
      const result = await clientApi.remoteAccessCreatePairing();
      if (!result.ok) {
        await refresh();
        return 'security.writeFailed';
      }
      issued = true;
      setNow(Date.now());
      rememberPairing({ pairingId: result.pairingId, expiresAtMs: result.expiresAtMs, drawing: pairingQr(result.uri), revision: current.revision });
      setAcceptedId(undefined);
      return undefined;
    });
    return issued;
  }, [refresh]);

  const confirmPairing = useCallback(async (confirmation: RemoteAccessConfirmation) => {
    let confirmed = false;
    await act(async () => {
      const receipt = await clientApi.remoteAccessConfirmPairing({
        confirmationId: confirmation.confirmationId, fingerprint: confirmation.fingerprint,
      });
      if (receipt.ok) {
        confirmed = true;
        setAcceptedId(confirmation.confirmationId);
        if (pairingRef.current?.pairingId === confirmation.pairingId) rememberPairing(undefined);
      }
      await refresh();
      return receipt.ok ? undefined : 'security.writeFailed';
    });
    return confirmed;
  }, [refresh]);

  const enableAndPair = useCallback(async () => {
    const current = statusRef.current;
    if (!current) return false;
    let issued = false;
    await act(async () => {
      const result = await clientApi.remoteAccessSetConfig({
        expectedRevision: current.revision,
        enabled: true,
        ...(!current.lanDiscoveryEnabled ? { lanDiscoveryEnabled: true } : {}),
      });
      if (!result.ok) {
        const refreshed = await refresh();
        return result.code === 'REMOTE_ACCESS_CONFLICT' && refreshed ? 'security.conflict' : 'security.writeFailed';
      }
      setStatus(result);
      statusRef.current = result;
      const created = await clientApi.remoteAccessCreatePairing();
      if (!created.ok) {
        await refresh();
        return 'security.writeFailed';
      }
      issued = true;
      setNow(Date.now());
      rememberPairing({ pairingId: created.pairingId, expiresAtMs: created.expiresAtMs, drawing: pairingQr(created.uri), revision: result.revision });
      setAcceptedId(undefined);
      await refresh();
      return undefined;
    });
    return issued;
  }, [refresh]);

  const revokeDevice = useCallback(async (device: RemoteAccessDevice) => {
    await act(async () => {
      const result = await clientApi.remoteAccessRevokeDevice({ deviceId: device.deviceId });
      if (result.ok) setDevices(items => items?.filter(item => item.deviceId !== result.deviceId));
      await refresh();
      return result.ok ? undefined : 'security.writeFailed';
    });
  }, [refresh]);

  const dismissConfirmation = useCallback((confirmationId: string) => {
    setDismissedIds(current => new Set([...current, confirmationId]));
  }, []);

  return {
    status, devices, readFailed, feedback, busy, pairing, now, acceptedId, dismissedIds,
    refresh, changeConfig, issuePairing, confirmPairing, enableAndPair, revokeDevice, dismissConfirmation,
  };
}

export function MobileRemoteEntry({ i18n, usageOpen = false, onOpen, onOpenRemoteSettings }: {
  readonly i18n: I18nRuntime;
  readonly usageOpen?: boolean;
  readonly onOpen?: () => void;
  readonly onOpenRemoteSettings: (trigger?: HTMLButtonElement) => void;
}) {
  const buttonRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [restoreFocus, setRestoreFocus] = useState(true);
  const remote = useSidebarMobileRemote(open);
  const dot = sidebarRemoteDot(remote.status, remote.devices);
  useEffect(() => { if (usageOpen) setOpen(false); }, [usageOpen]);
  useInteractionLayer(open, {
    roots: [panelRef], trigger: buttonRef, outside: true, restoreFocusOnOutside: true,
    restoreFocus, closeOnTriggerRemoval: true, identity: 'mobile-remote', onClose: () => setOpen(false),
  });
  return <>
    <button
      ref={buttonRef}
      type="button"
      className={`bot-remote-button${open ? ' is-active' : ''}`}
      aria-label={i18n.t('mobileRemote.popoverTitle')}
      title={i18n.t('mobileRemote.popoverTitle')}
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={() => {
        setRestoreFocus(true);
        setOpen(current => {
          const next = !current;
          if (next) onOpen?.();
          return next;
        });
      }}
    >
      <PeerIcon name="smartphone" size={15} strokeWidth={1.65} />
      {dot !== 'none' && <span className="bot-remote-dot" data-tone={dot} aria-hidden="true" />}
    </button>
    {open && createPortal(
      <MobileRemotePopover i18n={i18n} panelRef={panelRef} triggerRef={buttonRef} remote={remote}
        onOpenSettings={() => {
          setRestoreFocus(false);
          setOpen(false);
          onOpenRemoteSettings(buttonRef.current ?? undefined);
        }} />,
      document.body,
    )}
  </>;
}

function MobileRemotePopover({ i18n, panelRef, triggerRef, remote, onOpenSettings }: {
  readonly i18n: I18nRuntime;
  readonly panelRef: RefObject<HTMLDivElement | null>;
  readonly triggerRef: RefObject<HTMLButtonElement | null>;
  readonly remote: ReturnType<typeof useSidebarMobileRemote>;
  readonly onOpenSettings: () => void;
}) {
  const { t, locale } = i18n;
  const titleId = useId();
  const [relayEdit, setRelayEdit] = useState(false);
  const [relayDraft, setRelayDraft] = useState('');
  const [pairingRequested, setPairingRequested] = useState(false);
  const [downloadOrigin, setDownloadOrigin] = useState<'connect' | 'pair' | null>(null);
  const downloadOpen = downloadOrigin !== null;
  const autoKey = useRef('');
  const {
    status, devices, readFailed, feedback, busy, pairing, now, acceptedId, dismissedIds,
    refresh, changeConfig, issuePairing, confirmPairing, enableAndPair, revokeDevice, dismissConfirmation,
  } = remote;
  const pendingOptions = { acceptedId, pairingId: pairing?.pairingId, dismissedIds };
  const pending = pickPendingConfirmation(status, pendingOptions);
  const phrase = (kind: RemoteSummaryKind, count?: number) => t(summaryKey[kind], { count: count ?? 0 });
  const summary = readFailed ? t('security.readFailed') : remoteStatusSummary(status, devices, phrase, pendingOptions);
  const tone = !status?.enabled ? 'mute' : pending ? 'warn' : 'ok';
  const livePair = pairing && pairing.expiresAtMs > now ? pairing : undefined;
  const ready = Boolean(status?.enabled && status.candidateEndpoints.length > 0);
  const showPair = Boolean(status?.enabled && !pending && (pairingRequested || pairing || devices?.length === 0));

  useEffect(() => {
    if (!status?.enabled || busy || !devices || devices.length > 0 || pending || livePair) return;
    if (status.candidateEndpoints.length === 0) return;
    const key = String(status.revision);
    if (autoKey.current === key) return;
    autoKey.current = key;
    void issuePairing();
  }, [status, devices, busy, pending, livePair, issuePairing]);

  useLayoutEffect(() => {
    const panel = panelRef.current;
    const trigger = triggerRef.current;
    if (!panel || !trigger) return;
    const place = () => {
      const rect = trigger.getBoundingClientRect();
      const column = trigger.closest('.bot-column');
      const next = placeMobileRemotePopover({
        triggerLeft: rect.left,
        triggerTop: rect.top,
        columnLeft: column ? column.getBoundingClientRect().left : undefined,
        panelWidth: panel.offsetWidth,
        panelHeight: panel.offsetHeight,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      });
      const left = `${next.left}px`;
      const top = `${next.top}px`;
      const width = `${next.width}px`;
      if (panel.style.left !== left || panel.style.top !== top || panel.style.width !== width) {
        panel.style.left = left;
        panel.style.top = top;
        panel.style.width = width;
      }
      if (panel.dataset.placed !== 'true') panel.dataset.placed = 'true';
    };
    place();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(place);
    observer?.observe(panel);
    window.addEventListener('resize', place);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [panelRef, triggerRef, showPair, pending, relayEdit, devices, readFailed, feedback, livePair, downloadOpen]);

  function selectLan() {
    setRelayEdit(false);
    if (!status || (!status.relayUrl && status.lanDiscoveryEnabled && status.directEndpoints.length === 0)) return;
    void changeConfig({ lanDiscoveryEnabled: true, relayUrl: null, directEndpoints: [], directBindAddress: null });
  }

  function selectRelay() {
    if (!status) return;
    if (status.relayUrl) return;
    setRelayDraft('');
    setRelayEdit(true);
  }

  function saveRelay(event: FormEvent) {
    event.preventDefault();
    const relayUrl = relayDraft.trim();
    if (!relayUrl) return;
    void changeConfig({ relayUrl, lanDiscoveryEnabled: true }).then(saved => { if (saved) setRelayEdit(false); });
  }

  const relaySelected = Boolean(status?.relayUrl);
  const lanSelected = Boolean(status && !status.relayUrl && status.directEndpoints.length === 0);
  const downloadPhase = downloadOpen ? 'download' : status?.enabled === true ? 'connect' : status ? 'off' : 'loading';
  const downloadAffordance = mobileDownloadAffordances(downloadPhase);
  if (downloadAffordance.view === 'download') {
    return <div ref={panelRef} className="mobile-remote-popover motion-enter-rise" data-placed="false" role="dialog" aria-labelledby={titleId} aria-busy={busy}>
      <MobileDownloadView i18n={i18n} backToPairing={downloadOrigin === 'pair'} titleId={titleId}
        onBack={() => setDownloadOrigin(null)}
        onOpen={() => { void clientApi.openBrowserExternal(MOBILE_APP_DOWNLOAD_URL); }} />
    </div>;
  }
  return <div ref={panelRef} className="mobile-remote-popover motion-enter-rise" data-placed="false" role="dialog" aria-labelledby={titleId} aria-busy={busy}>
    <div className="mobile-remote-head">
      <div className="mobile-remote-identity">
        <span className="mobile-remote-badge"><PeerIcon name="smartphone" size={16} strokeWidth={1.7} /></span>
        <span className="mobile-remote-titles">
          <span className="mobile-remote-title" id={titleId}>{t('mobileRemote.popoverTitle')}</span>
          <span className="mobile-remote-status" role={readFailed || feedback ? 'alert' : 'status'}>
            <i className="mobile-remote-presence" data-tone={tone} aria-hidden="true" />
            {summary}
          </span>
        </span>
      </div>
      <Switch aria-label={t('mobileRemote.popoverTitle')} checked={status?.enabled === true} disabled={!status || busy}
        onCheckedChange={next => {
          if (!status) return;
          void changeConfig(next
            ? { enabled: true, ...(!status.lanDiscoveryEnabled ? { lanDiscoveryEnabled: true } : {}) }
            : { enabled: false });
        }} />
    </div>
    {feedback && <p className="mobile-remote-feedback" role="alert">{t(feedback)}</p>}
    {readFailed ? <div className="mobile-remote-alert" role="alert">
      <button type="button" className="mobile-remote-quiet" onClick={() => void refresh()}>{t('security.retry')}</button>
    </div> : !status ? <p className="mobile-remote-feedback" role="status">{t('security.loading')}</p> : status.enabled ? <>
      <div className="mobile-remote-channels" role="group" aria-label={t('mobileRemote.channels')}>
        <button type="button" className="mobile-remote-channel" aria-pressed={lanSelected} disabled={busy} onClick={selectLan}>{t('mobileRemote.lanOnly')}</button>
        <button type="button" className="mobile-remote-channel" aria-pressed={relaySelected} aria-expanded={relayEdit} disabled={busy} onClick={selectRelay}>{t('mobileRemote.withRelayShort')}</button>
      </div>
      {relayEdit && <form className="mobile-remote-relay" onSubmit={saveRelay}>
        <input type="url" value={relayDraft} required spellCheck={false} placeholder="wss://…" aria-label={t('mobileRemote.relayUrl')}
          onChange={event => setRelayDraft(event.target.value)} />
        <button type="submit" className="mobile-remote-quiet" disabled={busy}>{t('security.save')}</button>
      </form>}
      {pending ? <section className="mobile-remote-card is-confirm">
        <p className="mobile-remote-confirm-lead"><i className="mobile-remote-presence" data-tone="warn" aria-hidden="true" />{t('mobileRemote.confirmLead')}</p>
        <p className="mobile-remote-code">{formatPairingCode(pending.fingerprint)}</p>
        <p className="mobile-remote-hint">{t('mobileRemote.confirmHint')}</p>
        <div className="mobile-remote-actions">
          <button type="button" className="mobile-remote-quiet" disabled={busy} onClick={() => dismissConfirmation(pending.confirmationId)}>{t('security.cancel')}</button>
          <button type="button" className="mobile-remote-primary" disabled={busy} onClick={() => void confirmPairing(pending)}>{t('mobileRemote.confirmAccept')}</button>
        </div>
      </section> : showPair ? <section className="mobile-remote-card is-pair">
        {livePair && <div className="mobile-remote-qr">
          <svg role="img" aria-label={t('mobileRemote.qrLabel')} width={108} height={108}
            viewBox={`0 0 ${livePair.drawing.size} ${livePair.drawing.size}`} shapeRendering="crispEdges">
            <rect width="100%" height="100%" fill="white" />
            <path fill="black" d={livePair.drawing.path} />
          </svg>
        </div>}
        <div className="mobile-remote-copy">
          <span className="mobile-remote-heading">{t('mobileRemote.pairHeading')}</span>
          <p className="mobile-remote-hint">{livePair ? t('mobileRemote.pairBody') : ready ? t('mobileRemote.generating') : t('mobileRemote.lanUnavailable')}</p>
          <div className="mobile-remote-meta">
            <span className={`mobile-remote-countdown${livePair ? '' : ' is-expired'}`} aria-live="off">{pairing
              ? livePair
                ? t('mobileRemote.pairCountdown', { time: remainingPairingTime(livePair.expiresAtMs, now) })
                : t('mobileRemote.pairExpired')
              : ''}</span>
            <button type="button" className="mobile-remote-quiet" disabled={busy || !ready}
              onClick={() => { setPairingRequested(true); void issuePairing(); }}>
              <PeerIcon name="refresh" size={12} />{t('mobileRemote.refresh')}
            </button>
          </div>
        </div>
      </section> : <div className="mobile-remote-pair-prompt">
        <span>{t('mobileRemote.pairNewPrompt')}</span>
        <button type="button" className="mobile-remote-quiet mobile-remote-pair-new" disabled={busy || !ready}
          onClick={() => { setPairingRequested(true); void issuePairing(); }}>
          <PeerIcon name="qrCode" size={13} />{t('mobileRemote.pairNew')}
        </button>
      </div>}
      {!!devices?.length && <section className="mobile-remote-devices">
        <h3>{t('mobileRemote.deviceCount', { count: devices.length })}</h3>
        {devices.map(device => {
          const online = device.activeConnections > 0;
          const channel = device.channel ? t(channelKey[device.channel]) : '';
          const activity = activityText(device.lastActiveAtMs, now, t, locale);
          return <div className="mobile-remote-device" key={device.deviceId}>
            <i className="mobile-remote-presence" data-tone={online ? 'ok' : 'mute'} aria-hidden="true" />
            <div className="mobile-remote-device-copy">
              <div className="mobile-remote-device-name">
                <strong>{device.deviceName}</strong>
                <em className={online ? undefined : 'is-offline'}>{t(online ? 'mobileRemote.online' : 'mobileRemote.offline')}</em>
              </div>
              <span className="mobile-remote-device-meta">{[channel, activity].filter(Boolean).join(' · ')}</span>
            </div>
            <button type="button" className="mobile-remote-disconnect" disabled={busy}
              aria-label={t('mobileRemote.disconnectNamed', { name: device.deviceName })}
              onClick={() => void revokeDevice(device)}>{t('mobileRemote.disconnect')}</button>
          </div>;
        })}
      </section>}
    </> : <section className="mobile-remote-card is-off">
      <span className="mobile-remote-off-title">{t('mobileRemote.offTitle')}</span>
      <p className="mobile-remote-hint">{t('mobileRemote.offBody')}</p>
      <ul className="mobile-remote-points">
        <li className="mobile-remote-point"><PeerIcon name="wifi" size={13} />{t('mobileRemote.offLan')}</li>
        <li className="mobile-remote-point"><PeerIcon name="shieldCheck" size={13} />{t('mobileRemote.offE2ee')}</li>
      </ul>
      <div className="mobile-remote-actions">
        {downloadAffordance.cardDownload === 1 && <button type="button" className="mobile-remote-ghost" onClick={() => setDownloadOrigin('connect')}>
          <PeerIcon name="download" size={13} /><span>{t('mobileRemote.downloadApp')}</span>
        </button>}
        <button type="button" className="mobile-remote-primary" disabled={busy} onClick={() => void enableAndPair()}>{t('mobileRemote.enableAndPair')}</button>
      </div>
    </section>}
    <div className="mobile-remote-foot">
      <button type="button" className="mobile-remote-link" onClick={onOpenSettings}>
        <span>{t('mobileRemote.fullSettings')}</span><PeerIcon name="arrowRight" size={12} />
      </button>
      {downloadAffordance.footerDownload === 1
        ? <button type="button" className="mobile-remote-link is-end" onClick={() => setDownloadOrigin('pair')}>
          <PeerIcon name="download" size={12} /><span>{t('mobileRemote.downloadApp')}</span>
        </button>
        : <span className="mobile-remote-e2ee"><PeerIcon name="shieldCheck" size={12} />{t('mobileRemote.e2ee')}</span>}
    </div>
  </div>;
}
