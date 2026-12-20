import type { UpdaterEvent, UpdaterStatus } from '@peer-agent/protocol';

const clearedTransfer = {
  percent: undefined,
  transferredBytes: undefined,
  totalBytes: undefined,
  bytesPerSecond: undefined,
  downloadStage: undefined,
  packageSizeBytes: undefined,
  isFallbackFull: undefined,
};

export function reduceUpdaterStatus(base: UpdaterStatus, event: UpdaterEvent): UpdaterStatus {
  const { type, version, message, releaseUrl, releaseNotes, percent, ...telemetry } = event;
  switch (type) {
    case 'checking-for-update':
      return { ...base, ...clearedTransfer, phase: 'checking', error: undefined };
    case 'update-available':
      return {
        ...base,
        ...clearedTransfer,
        phase: 'available',
        availableVersion: version,
        releaseNotes,
        packageSizeBytes: event.packageSizeBytes,
        error: undefined,
        releaseUrl: undefined,
      };
    case 'update-not-available':
      return {
        ...base,
        ...clearedTransfer,
        phase: 'not-available',
        availableVersion: undefined,
        releaseNotes: undefined,
        error: undefined,
        releaseUrl: undefined,
      };
    case 'download-progress':
      // A connecting event explicitly starts a retry. Late samples leave terminal phases intact.
      if (base.phase === 'downloaded' || (base.phase === 'error' && telemetry.downloadStage !== 'connecting')) return base;
      return {
        ...base,
        // A staged event carries a fresh sample. Legacy percent-only events remain partial updates.
        ...(telemetry.downloadStage ? {
          transferredBytes: undefined,
          totalBytes: undefined,
          bytesPerSecond: undefined,
        } : {}),
        ...telemetry,
        phase: 'downloading',
        percent: percent ?? base.percent,
        error: undefined,
        releaseUrl: undefined,
      };
    case 'update-downloaded':
      return {
        ...base,
        ...telemetry,
        phase: 'downloaded',
        percent: 100,
        bytesPerSecond: undefined,
        availableVersion: version ?? base.availableVersion,
        releaseNotes: releaseNotes ?? base.releaseNotes,
        error: undefined,
        releaseUrl: undefined,
      };
    case 'error':
      return {
        ...base,
        ...clearedTransfer,
        phase: 'error',
        error: message,
        releaseUrl: releaseUrl ?? base.releaseUrl,
      };
    default:
      return base;
  }
}
