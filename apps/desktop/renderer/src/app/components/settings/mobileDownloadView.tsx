import { useEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../../ui/icons';
import { SecurityRow } from './SecurityRows';
import { pairingQr } from './pairingQr';
import { MOBILE_APP_DOWNLOAD_URL, copyText } from './mobileDownload';
import '../../../project-agent/styles/mobile-remote-popover.css';

const QR_PX = 108;

function useDownloadCopy() {
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  async function copy() {
    const ok = await copyText(MOBILE_APP_DOWNLOAD_URL);
    if (!ok) return;
    setCopied(true);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1_500);
  }
  return { copied, copy };
}

function DownloadQr({ label }: { readonly label: string }) {
  const drawing = pairingQr(MOBILE_APP_DOWNLOAD_URL);
  return <div className="mobile-remote-qr">
    <svg role="img" aria-label={label} width={QR_PX} height={QR_PX}
      viewBox={`0 0 ${drawing.size} ${drawing.size}`} shapeRendering="crispEdges">
      <rect width="100%" height="100%" fill="white" />
      <path fill="black" d={drawing.path} />
    </svg>
  </div>;
}

export function MobileDownloadView({ i18n, backToPairing, titleId, onBack, onOpen }: {
  readonly i18n: I18nRuntime;
  readonly backToPairing: boolean;
  readonly titleId: string;
  readonly onBack: () => void;
  readonly onOpen: () => void;
}) {
  const { t } = i18n;
  const { copied, copy } = useDownloadCopy();
  return <>
    <div className="mobile-remote-subhead">
      <button type="button" className="mobile-remote-back" onClick={onBack}>
        <PeerIcon name="chevronLeft" size={13} />
        <span>{t(backToPairing ? 'mobileRemote.downloadBackPair' : 'mobileRemote.downloadBackConnect')}</span>
      </button>
      <span className="mobile-remote-subtitle" id={titleId}>{t('mobileRemote.downloadTitle')}</span>
    </div>
    <section className="mobile-remote-card is-download">
      <DownloadQr label={t('mobileRemote.downloadQrLabel')} />
      <div className="mobile-remote-copy">
        <span className="mobile-remote-heading">{t('mobileRemote.downloadScan')}</span>
        <p className="mobile-remote-hint">{t('mobileRemote.downloadScanHint')}</p>
        <div className="mobile-remote-platforms">
          <p className="mobile-remote-platform">
            <i className="mobile-remote-presence" data-tone="ok" aria-hidden="true" />
            <span className="mobile-remote-platform-name">{t('mobileRemote.downloadAndroid')}</span>
            <span>{t('mobileRemote.downloadAndroidNote')}</span>
          </p>
          <p className="mobile-remote-platform">
            <i className="mobile-remote-presence" data-tone="mute" aria-hidden="true" />
            <span className="mobile-remote-platform-name">{t('mobileRemote.downloadIos')}</span>
            <span>{t('mobileRemote.downloadIosNote')}</span>
          </p>
        </div>
      </div>
    </section>
    <div className="mobile-remote-actions is-split">
      <button type="button" className="mobile-remote-quiet" onClick={() => void copy()}>
        <PeerIcon name="copy" size={12} />
        <span>{copied ? t('mobileRemote.downloadCopied') : t('mobileRemote.downloadCopy')}</span>
      </button>
      <button type="button" className="mobile-remote-primary" onClick={onOpen}>
        <span>{t('mobileRemote.downloadOpenBrowser')}</span>
        <PeerIcon name="externalLink" size={12} />
      </button>
    </div>
  </>;
}

export function MobileAppDownloadRow({ i18n, open, onToggle, onOpen }: {
  readonly i18n: I18nRuntime;
  readonly open: boolean;
  readonly onToggle: () => void;
  readonly onOpen: () => void;
}) {
  const { t } = i18n;
  const { copied, copy } = useDownloadCopy();
  return <SecurityRow title={t('mobileRemote.appTitle')} description={t('mobileRemote.appBody')}
    action={<>
      <button type="button" className="security-button" data-variant="quiet" aria-expanded={open} onClick={onToggle}>
        <PeerIcon name="qrCode" size={13} />
        {t(open ? 'mobileRemote.downloadQrHide' : 'mobileRemote.downloadQrShow')}
      </button>
      <button type="button" className="security-button" data-variant="quiet" onClick={onOpen}>
        {t('mobileRemote.downloadOpenPage')}
        <PeerIcon name="externalLink" size={12} />
      </button>
    </>}>
    {open && <div className="security-download">
      <DownloadQr label={t('mobileRemote.downloadQrLabel')} />
      <div className="security-download-copy">
        <span className="security-download-title">{t('mobileRemote.downloadSettingsTitle')}</span>
        <p>{t('mobileRemote.downloadSettingsBody')}</p>
        <div className="security-download-link">
          <code className="security-download-url">{MOBILE_APP_DOWNLOAD_URL}</code>
          <button type="button" className="security-button" data-variant="quiet" onClick={() => void copy()}>
            <PeerIcon name="copy" size={12} />
            {copied ? t('mobileRemote.downloadCopied') : t('mobileRemote.downloadCopy')}
          </button>
        </div>
      </div>
    </div>}
  </SecurityRow>;
}
