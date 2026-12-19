import type { RemoteAccessConfirmation, RemoteAccessDevice, RemoteAccessStatus } from '@peer-agent/protocol';

export type RemoteDotTone = 'none' | 'ok' | 'warn';

export interface PendingConfirmationOptions {
  readonly acceptedId?: string;
  readonly pairingId?: string;
  readonly dismissedIds?: ReadonlySet<string>;
}

type RemoteSnapshot = Pick<RemoteAccessStatus, 'enabled' | 'relayUrl' | 'candidateEndpoints' | 'pendingConfirmations' | 'activeConnections'> | undefined;
type DeviceSnapshot = readonly Pick<RemoteAccessDevice, 'activeConnections'>[] | undefined;

/** Sidebar dot: silent when off or not yet ready, amber for a 6-digit confirmation, green when reachable. */
export function sidebarRemoteDot(status: RemoteSnapshot, devices?: DeviceSnapshot): RemoteDotTone {
  if (!status?.enabled) return 'none';
  if (pickPendingConfirmation(status, undefined)) return 'warn';
  if (status.candidateEndpoints.length > 0 || onlineDeviceCount(status, devices) > 0) return 'ok';
  return 'none';
}

/** The confirmation the host can honestly show: enabled, six digits, and still this pairing. */
export function pickPendingConfirmation(
  status: Pick<RemoteAccessStatus, 'enabled' | 'pendingConfirmations'> | undefined,
  options?: PendingConfirmationOptions,
): RemoteAccessConfirmation | undefined {
  if (!status?.enabled) return undefined;
  return status.pendingConfirmations.find(item => item.confirmationId !== options?.acceptedId
    && !options?.dismissedIds?.has(item.confirmationId)
    && (!options?.pairingId || item.pairingId === options.pairingId)
    && /^\d{6}$/.test(item.fingerprint));
}

export function onlineDeviceCount(
  status: { readonly activeConnections?: readonly unknown[] } | undefined,
  devices: DeviceSnapshot,
): number {
  if (devices) return devices.reduce((count, device) => count + (device.activeConnections > 0 ? 1 : 0), 0);
  return status?.activeConnections?.length ?? 0;
}

export type RemoteSummaryKind = 'off' | 'pending' | 'lan' | 'relay' | 'online';

/** Assemble the one-line status. Online count is appended only to a ready channel, never to the quiet or confirm lines. */
export function remoteStatusSummary(
  status: Pick<RemoteAccessStatus, 'enabled' | 'relayUrl' | 'pendingConfirmations' | 'activeConnections'> | undefined,
  devices: DeviceSnapshot,
  phrase: (kind: RemoteSummaryKind, count?: number) => string,
  options?: PendingConfirmationOptions,
): string {
  if (!status?.enabled) return phrase('off');
  if (pickPendingConfirmation(status, options)) return phrase('pending');
  const base = status.relayUrl ? phrase('relay') : phrase('lan');
  const online = onlineDeviceCount(status, devices);
  return online > 0 ? `${base}${phrase('online', online)}` : base;
}

/** `482917` → `482 · 917`. Anything that is not six digits stays unchanged. */
export function formatPairingCode(fingerprint: string): string {
  if (!/^\d{6}$/.test(fingerprint)) return fingerprint;
  return `${fingerprint.slice(0, 3)} · ${fingerprint.slice(3)}`;
}

export function placeMobileRemotePopover(input: {
  readonly triggerLeft: number;
  readonly triggerTop: number;
  readonly columnLeft?: number;
  readonly panelWidth: number;
  readonly panelHeight: number;
  readonly viewportWidth: number;
  readonly viewportHeight: number;
}): { left: number; top: number; width: number } {
  const margin = 12;
  const gap = 9;
  const width = Math.min(372, Math.max(0, input.viewportWidth - margin * 2));
  const preferred = input.columnLeft == null ? input.triggerLeft : input.columnLeft + 2;
  const left = Math.max(margin, Math.min(preferred, Math.max(margin, input.viewportWidth - width - margin)));
  const top = Math.max(margin, Math.min(input.triggerTop - gap - input.panelHeight, Math.max(margin, input.viewportHeight - input.panelHeight - margin)));
  return { left, top, width };
}
