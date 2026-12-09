import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { RemoteAccessConfigPatch, RemoteAccessConfirmation, RemoteAccessDevice, RemoteAccessStatus } from '@peer-agent/protocol';
import { clientApi } from '../../../clientApi';
import { useUnsavedChanges } from '../../../ui/forms/UnsavedChanges';
import { Switch } from '../../../ui/boolean-controls/Switch';
import { PeerIcon } from '../../../ui/icons';
import { SecurityReadFailure, SecurityRow, SecuritySection, SecurityStatus } from './SecurityRows';
import { MOBILE_APP_DOWNLOAD_URL } from './mobileDownload';
import { MobileAppDownloadRow } from './mobileDownloadView';
import { pairingQr, remainingPairingTime } from './pairingQr';

type Pairing = { readonly pairingId: string; readonly expiresAtMs: number; readonly drawing: ReturnType<typeof pairingQr>; readonly revision: number };
type RemoteFeedback = 'security.conflict' | 'security.writeFailed' | 'mobileRemote.revoked' | 'mobileRemote.revokedPending' | 'mobileRemote.pairConfirmed';

export function MobileRemoteAccess({ i18n, children }: { i18n: I18nRuntime; children?: ReactNode }) {
  const { t } = i18n;
  const [remote, setRemote] = useState<RemoteAccessStatus>();
  const [devices, setDevices] = useState<readonly RemoteAccessDevice[]>();
  const [readFailed, setReadFailed] = useState(false);
  const [feedback, setFeedback] = useState<RemoteFeedback>();
  const [pairing, setPairing] = useState<Pairing>();
  const [busy, setBusy] = useState(false);
  const [relayEdit, setRelayEdit] = useState(false);
  const [relayDraft, setRelayDraft] = useState('');
  const [now, setNow] = useState(Date.now);
  const [legacy, setLegacy] = useState(false);
  const [accepted, setAccepted] = useState<string>();
  const [downloadQrOpen, setDownloadQrOpen] = useState(false);
  const busyRef = useRef(false);
  const mounted = useRef(false);
  const readId = useRef(0);
  const [relayDirty, setRelayDirty] = useState(false);
  useUnsavedChanges({ dirty: relayDirty, busy, discard: () => { setRelayEdit(false); setRelayDirty(false); } });
  const devicesHeading = useRef<HTMLHeadingElement>(null);

  async function refresh() {
    const id = ++readId.current;
    const [statusResult, deviceResult] = await Promise.allSettled([
      Promise.resolve().then(() => clientApi.remoteAccessStatus()),
      Promise.resolve().then(() => clientApi.remoteAccessListDevices()),
    ]);
    if (!mounted.current || id !== readId.current) return false;
    const status = statusResult.status === 'fulfilled' && statusResult.value.ok ? statusResult.value : undefined;
    const list = deviceResult.status === 'fulfilled' && deviceResult.value.ok ? deviceResult.value : undefined;
    if (!status || !list || status.hostId !== list.hostId || status.revision !== list.revision) {
      setReadFailed(true);
      setRemote(undefined);
      setDevices(undefined);
      return false;
    }
    setReadFailed(false);
    setRemote(status);
    setDevices(list.devices);
    return true;
  }

  useEffect(() => {
    mounted.current = true;
    void refresh();
    let reading = false;
    const poll = window.setInterval(() => {
      if (busyRef.current || reading) return;
      reading = true;
      void refresh().finally(() => { reading = false; });
    }, 1_000);
    return () => {
      mounted.current = false;
      readId.current += 1;
      window.clearInterval(poll);
    };
  }, []);

  const enabled = remote?.enabled === true;
  const currentPair = enabled && pairing && pairing.revision === remote?.revision ? pairing : undefined;
  const livePair = currentPair && currentPair.expiresAtMs > now ? currentPair : undefined;

  useEffect(() => {
    if (!livePair) return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [livePair]);

  async function act(run: () => Promise<RemoteFeedback | undefined>) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setFeedback(undefined);
    readId.current += 1;
    try {
      const result = await run();
      if (mounted.current) setFeedback(result);
    } catch {
      if (mounted.current) setFeedback('security.writeFailed');
    } finally {
      busyRef.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  function changeConfig(patch: Omit<RemoteAccessConfigPatch, 'expectedRevision'>) {
    if (!remote) return;
    void act(async () => {
      const result = await clientApi.remoteAccessSetConfig({ expectedRevision: remote.revision, ...patch });
      if (result.ok) {
        setRemote(result);
        if (result.revision !== remote.revision) setPairing(undefined);
        setRelayEdit(false);
        setRelayDirty(false);
      }
      const refreshed = await refresh();
      if (result.ok) return;
      return result.code === 'REMOTE_ACCESS_CONFLICT' && refreshed ? 'security.conflict' : 'security.writeFailed';
    });
  }

  function issuePairing() {
    if (!remote?.enabled) return;
    void act(async () => {
      const result = await clientApi.remoteAccessCreatePairing();
      if (!result.ok) {
        await refresh();
        return 'security.writeFailed';
      }
      setNow(Date.now());
      setPairing({ pairingId: result.pairingId, expiresAtMs: result.expiresAtMs, drawing: pairingQr(result.uri), revision: remote.revision });
      setAccepted(undefined);
    });
  }

  function confirmPairing(confirmation: RemoteAccessConfirmation) {
    void act(async () => {
      const receipt = await clientApi.remoteAccessConfirmPairing({
        confirmationId: confirmation.confirmationId, fingerprint: confirmation.fingerprint,
      });
      if (receipt.ok) {
        setAccepted(confirmation.confirmationId);
        if (currentPair?.pairingId === confirmation.pairingId) setPairing(undefined);
      }
      await refresh();
      return receipt.ok ? 'mobileRemote.pairConfirmed' : 'security.writeFailed';
    });
  }

  function revoke(device: RemoteAccessDevice) {
    void act(async () => {
      const result = await clientApi.remoteAccessRevokeDevice({ deviceId: device.deviceId });
      if (result.ok) {
        setDevices(items => items?.filter(item => item.deviceId !== result.deviceId));
        devicesHeading.current?.focus({ preventScroll: true });
      }
      await refresh();
      if (!result.ok) return 'security.writeFailed';
      return result.relayCleanupPending ? 'mobileRemote.revokedPending' : 'mobileRemote.revoked';
    });
  }

  function saveRelay(event: FormEvent) {
    event.preventDefault();
    const relayUrl = relayDraft.trim();
    if (relayUrl) changeConfig({ relayUrl, lanDiscoveryEnabled: true });
  }

  const relayReadiness = remote?.relayUrl
    ? remote.candidateEndpoints.some(endpoint => endpoint.kind === 'relay')
      ? remote.relayRoutesReady ? 'mobileRemote.relayReady' : undefined
      : enabled ? 'mobileRemote.relayUnavailable' : undefined
    : 'mobileRemote.noRelay';
  const pending = enabled ? remote?.pendingConfirmations.find(item => item.confirmationId !== accepted
    && (!currentPair || item.pairingId === currentPair.pairingId)
    && /^\d{6}$/.test(item.fingerprint)) : undefined;
  const zeroNetwork = remote && !remote.enabled && !remote.lanListener && !remote.directListener && !remote.lanAdvertising;
  const ready = enabled && remote.candidateEndpoints.length > 0;
  const feedbackIsError = feedback === 'security.conflict' || feedback === 'security.writeFailed';
  return <div className="security-page-group">
    <article className="security-page" aria-label={t('settings.remote')}>
      <header><h1>{t('settings.remote')}</h1><p>{t('mobileRemote.intro')}</p></header>
      <SecuritySection title={t('mobileRemote.section')}
        note={zeroNetwork ? <SecurityStatus>{t('mobileRemote.closed')}</SecurityStatus>
          : enabled ? <SecurityStatus tone="ok">{t('mobileRemote.enabled')}</SecurityStatus> : undefined}>
        {readFailed && <SecurityReadFailure i18n={i18n} onRetry={() => { void refresh(); }} />}
        {!remote && !readFailed && <p className="security-feedback" role="status">{t('security.loading')}</p>}
        {feedback && <p className="security-feedback" role={feedbackIsError ? 'alert' : 'status'}>{t(feedback)}</p>}
        <SecurityRow title={t('mobileRemote.enable')} description={t('mobileRemote.enableHint')}
          action={<Switch aria-label={t('mobileRemote.enable')} checked={enabled} disabled={!remote || busy}
            onCheckedChange={next => changeConfig({ enabled: next, ...(next && !remote?.lanDiscoveryEnabled
              ? { lanDiscoveryEnabled: true } : {}) })} />} />
        <SecurityRow title={t('mobileRemote.channels')} description={<>{t('mobileRemote.channelsHint')}
          {enabled && <> {t(remote.lanAdvertising ? 'mobileRemote.lanReady' : 'mobileRemote.lanUnavailable')}.</>}
          {relayReadiness && <> {t(relayReadiness)}</>}</>}
          action={<div className="security-segments" role="group" aria-label={t('mobileRemote.channels')}>
            <button type="button" aria-pressed={Boolean(remote && !remote.relayUrl && !remote.directEndpoints.length)}
              disabled={!remote || busy}
              onClick={() => changeConfig({ lanDiscoveryEnabled: true, relayUrl: null, directEndpoints: [], directBindAddress: null })}>{t('mobileRemote.lanOnly')}</button>
            <button type="button" aria-pressed={Boolean(remote?.relayUrl && remote.lanDiscoveryEnabled)}
              disabled={!remote || busy}
              aria-expanded={relayEdit}
              onClick={() => { if (!relayEdit) setRelayDraft(remote?.relayUrl ?? relayDraft); setRelayEdit(true); }}>{t('mobileRemote.withRelay')}</button>
          </div>}>
          {relayEdit && <form className="security-editor" onSubmit={saveRelay}>
            <label>{t('mobileRemote.relayUrl')}<input type="url" value={relayDraft}
              placeholder="wss://example.com/relay" required spellCheck={false}
              onChange={event => { setRelayDraft(event.target.value); setRelayDirty(true); }} /></label>
            <button type="submit" className="security-button" data-variant="quiet" disabled={busy || !remote}>{t('security.save')}</button>
            <button type="button" className="security-button" onClick={() => { setRelayEdit(false); setRelayDirty(false); }}>{t('security.cancel')}</button>
          </form>}
        </SecurityRow>
        <MobileAppDownloadRow i18n={i18n} open={downloadQrOpen}
          onToggle={() => setDownloadQrOpen(value => !value)}
          onOpen={() => { void clientApi.openBrowserExternal(MOBILE_APP_DOWNLOAD_URL); }} />
        {enabled && <div className="security-pairing">
          {livePair && !pending && <svg className="security-qr" role="img" aria-label={t('mobileRemote.qrLabel')}
            width={livePair.drawing.size * 3} height={livePair.drawing.size * 3}
            viewBox={`0 0 ${livePair.drawing.size} ${livePair.drawing.size}`} shapeRendering="crispEdges">
            <rect width="100%" height="100%" fill="white" />
            <path fill="black" d={livePair.drawing.path} />
          </svg>}
          <div className="security-pairing-info">
            <h3>{t('mobileRemote.pairTitle')}</h3>
            <p>{t('mobileRemote.pairGuide')}</p>
            {pending && <div className="security-fingerprint">{pending.fingerprint.replace(/(\d{3})(\d{3})/, '$1 · $2')}</div>}
            <div className="security-pairing-actions">
              {pending ? <>
                <SecurityStatus tone="ok">{t('mobileRemote.pairScanned')}</SecurityStatus>
                <button type="button" className="security-button" data-variant="quiet" disabled={busy}
                  onClick={() => confirmPairing(pending)}>{t('mobileRemote.pairConfirm')}</button>
              </> : <>
                {currentPair && <span aria-live="off"><SecurityStatus tone={livePair ? 'ok' : 'warn'}>{livePair
                  ? t('mobileRemote.pairRemaining', { time: remainingPairingTime(livePair.expiresAtMs, now) })
                  : t('mobileRemote.pairExpired')}</SecurityStatus></span>}
                <button type="button" className="security-button" data-variant="quiet" disabled={busy || !ready}
                  onClick={issuePairing}>{t(currentPair ? 'mobileRemote.pairRefresh' : 'mobileRemote.pairStart')}</button>
              </>}
            </div>
          </div>
        </div>}
      </SecuritySection>
      <section className="security-section" aria-labelledby="mobile-remote-devices">
        <header className="security-section-heading">
          <h2 id="mobile-remote-devices" ref={devicesHeading} tabIndex={-1}>{t('mobileRemote.devices')}</h2>
          <p>{t('mobileRemote.devicesHint')}</p>
        </header>
        <ul className="security-list">
          {devices?.map(device => <li key={device.deviceId}>
            <div>
              <SecurityStatus tone={device.activeConnections ? 'ok' : 'muted'}>
                <strong>{device.deviceName}</strong> <span>{t(device.activeConnections ? 'mobileRemote.online' : 'mobileRemote.offline')}</span>
              </SecurityStatus>
              <p>{device.channel && <>{t(`mobileRemote.${device.channel}`)} · </>}
                {device.lastActiveAtMs > 0 && t('mobileRemote.lastActive', { time: new Date(device.lastActiveAtMs).toLocaleString(i18n.locale) })}</p>
            </div>
            <button type="button" className="security-button" data-variant="danger"
              aria-label={t('mobileRemote.revokeNamed', { name: device.deviceName })} disabled={busy}
              onClick={() => revoke(device)}>{t('mobileRemote.revoke')}</button>
          </li>)}
          {!!devices && !devices.length && <li><p>{t('mobileRemote.noDevices')}</p></li>}
        </ul>
      </section>
      {children && <div>
        <button type="button" className="security-button" aria-expanded={legacy} onClick={() => setLegacy(value => !value)}>
          <PeerIcon name={legacy ? 'chevronDown' : 'chevronRight'} size={14} />{t('mobileRemote.gateway')}
        </button>
      </div>}
    </article>
    {legacy && children}
  </div>;
}
