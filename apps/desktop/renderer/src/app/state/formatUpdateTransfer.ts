import { createI18n, DEFAULT_LOCALE, type I18nRuntime, type LocaleCode } from '@peer-agent/i18n';
import type { UpdaterDownloadTelemetry } from '@peer-agent/protocol';

const KB = 1024;
const MB = KB * KB;
const GB = MB * KB;

function byteSizeParts(bytes: number): readonly [string, string] {
  if (bytes >= GB) return [(bytes / GB).toFixed(2), 'GB'];
  if (bytes >= MB) return [(bytes / MB).toFixed(1), 'MB'];
  return [String(Math.max(1, Math.round(bytes / KB))), 'KB'];
}

export function formatByteSize(bytes: number | undefined): string | null {
  return bytes != null && Number.isFinite(bytes) && bytes >= 0 ? byteSizeParts(bytes).join(' ') : null;
}

export function formatTransferPair(
  transferredBytes: number | undefined,
  totalBytes: number | undefined,
  locale: LocaleCode = DEFAULT_LOCALE,
): string | null {
  if (transferredBytes == null || !Number.isFinite(transferredBytes) || transferredBytes < 0) return null;
  const [amount, unit] = byteSizeParts(transferredBytes);
  if (totalBytes == null || !Number.isFinite(totalBytes) || totalBytes <= 0) {
    return createI18n(locale).t('updater.transfer.transferred', { size: `${amount} ${unit}` });
  }
  const [total, totalUnit] = byteSizeParts(totalBytes);
  return `${amount}${unit === totalUnit ? '' : ` ${unit}`} / ${total} ${totalUnit}`;
}

export function formatSpeed(bytesPerSecond: number | undefined): string | null {
  if (bytesPerSecond == null || !Number.isFinite(bytesPerSecond) || bytesPerSecond < KB) return null;
  return bytesPerSecond >= MB
    ? `${(bytesPerSecond / MB).toFixed(1)} MB/s`
    : `${Math.round(bytesPerSecond / KB)} KB/s`;
}

export function formatEta(
  transferredBytes: number | undefined,
  totalBytes: number | undefined,
  bytesPerSecond: number | undefined,
  locale: LocaleCode,
): string | null {
  if (transferredBytes == null || transferredBytes < 0 || totalBytes == null
      || bytesPerSecond == null || formatSpeed(bytesPerSecond) === null) return null;
  const remaining = (totalBytes - transferredBytes) / bytesPerSecond;
  if (!Number.isFinite(remaining) || remaining < 1 || remaining > 3600) return null;
  const rounded = Math.round(remaining);
  const minutes = Math.floor(rounded / 60);
  const seconds = rounded % 60;
  const { t } = createI18n(locale);
  if (minutes === 0) return t('updater.transfer.etaSeconds', { seconds });
  if (seconds === 0) return t('updater.transfer.etaMinutes', { minutes });
  return t('updater.transfer.etaMinutesSeconds', { minutes, seconds });
}

export function describeUpdateTransfer(
  status: UpdaterDownloadTelemetry & { readonly availableVersion?: string },
  i18n: I18nRuntime,
) {
  const verifying = status.downloadStage === 'verifying';
  const connecting = status.downloadStage === 'connecting';
  const packageSize = formatByteSize(status.packageSizeBytes);
  const pair = connecting && status.transferredBytes === 0
    ? null
    : formatTransferPair(status.transferredBytes, status.totalBytes, i18n.locale);
  const speed = verifying ? null : formatSpeed(status.bytesPerSecond);
  const eta = verifying ? null : formatEta(status.transferredBytes, status.totalBytes, status.bytesPerSecond, i18n.locale);
  const transferred = formatByteSize(status.transferredBytes);
  const connection = packageSize
    ? i18n.t('updater.transfer.preparing', { size: packageSize })
    : i18n.t('updater.transfer.connecting');
  const title = verifying ? i18n.t('updater.transfer.verifying')
    : status.availableVersion ? i18n.t('updater.transfer.downloadingVersion', { version: status.availableVersion })
    : i18n.t('updater.modal.downloading');
  const hasTotal = status.totalBytes != null && Number.isFinite(status.totalBytes) && status.totalBytes > 0;
  const subtitle = verifying ? title
    : connecting ? connection
    : !hasTotal && transferred ? i18n.t('updater.transfer.subtitleTransferred', { size: transferred })
    : pair ?? title;
  const hasPercent = status.downloadStage !== 'downloading' || hasTotal;
  return { verifying, pair, speed, eta, title, subtitle, hasPercent, connection: connecting ? connection : null };
}
