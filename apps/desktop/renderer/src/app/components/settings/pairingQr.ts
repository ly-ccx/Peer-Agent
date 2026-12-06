import { encode } from './vendor/encode-qr.mjs';

export function pairingQr(uri: string) {
  // The four-module quiet zone is part of the SVG and remains white in both themes.
  const { size, data } = encode(uri, { border: 4, ecc: 'M' });
  const path = data.flatMap((row, y) => row.flatMap((dark, x) => dark ? [`M${x} ${y}h1v1h-1z`] : [])).join('');
  return { size, path };
}

export function remainingPairingTime(expiresAtMs: number, now: number): string {
  const seconds = Math.max(0, Math.ceil((expiresAtMs - now) / 1_000));
  return [Math.floor(seconds / 60), seconds % 60].map(part => String(part).padStart(2, '0')).join(':');
}
