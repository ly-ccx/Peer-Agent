export const MOBILE_APP_DOWNLOAD_URL = 'https://ly-ccx.github.io/Peer-Agent/#download-mobile';

export type MobileDownloadPhase = 'download' | 'connect' | 'off' | 'loading';

/** Where the single「下载手机端」entry lives. Loading and the download subview show none. */
export function mobileDownloadAffordances(phase: MobileDownloadPhase): {
  readonly view: MobileDownloadPhase;
  readonly cardDownload: number;
  readonly footerDownload: number;
} {
  if (phase === 'connect') return { view: phase, cardDownload: 0, footerDownload: 1 };
  if (phase === 'off') return { view: phase, cardDownload: 1, footerDownload: 0 };
  return { view: phase, cardDownload: 0, footerDownload: 0 };
}

/** Clipboard write that stays quiet when the window has no focus. */
export async function copyText(value: string): Promise<boolean> {
  try {
    if (globalThis.navigator?.clipboard?.writeText) {
      await globalThis.navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // An unfocused window rejects the async clipboard API.
  }
  try {
    const doc = globalThis.document;
    if (!doc?.body || typeof doc.execCommand !== 'function') return false;
    const area = doc.createElement('textarea');
    area.value = value;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.opacity = '0';
    doc.body.append(area);
    area.select();
    const copied = doc.execCommand('copy');
    area.remove();
    return copied;
  } catch {
    return false;
  }
}
