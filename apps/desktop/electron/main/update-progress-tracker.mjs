const SAMPLE_WINDOW_MS = 250;
const BROADCAST_INTERVAL_MS = 180;
const SPEED_EXPIRY_MS = 4000;
const EMA_WEIGHT = 0.28;

const extensions = { darwin: '.zip', win32: '.exe', linux: '.appimage' };

export function resolveUpdatePackageSize(info, platform = process.platform, arch = process.arch) {
  const files = Array.isArray(info?.files)
    ? info.files.filter((file) => Number.isSafeInteger(file?.size) && file.size > 0)
    : [];
  const extension = extensions[platform];
  const matching = extension
    ? files.filter((file) => String(file.url).split(/[?#]/)[0].toLowerCase().endsWith(extension))
    : [];
  const archMarker = new RegExp(`(?:^|[-_./])${arch}(?:[-_./]|$)`, 'i');
  return (matching.find((file) => archMarker.test(String(file.url))) ?? matching[0] ?? files[0])?.size;
}

function nonnegative(value) {
  return Number.isFinite(value) && value >= 0 ? value : undefined;
}

/** Owns one download attempt, including trailing broadcasts and stale rate expiry. */
export function createUpdateProgressTracker(packageSizeBytes, publish, {
  now = () => performance.now(),
  schedule = (callback, delay) => setTimeout(callback, delay),
  cancel = clearTimeout,
} = {}) {
  let progress = {
    percent: 0,
    transferredBytes: 0,
    totalBytes: packageSizeBytes,
    bytesPerSecond: undefined,
    downloadStage: 'connecting',
    packageSizeBytes,
    isFallbackFull: false,
  };
  let observedTotal;
  let windowStartedAt = now();
  let windowBytes = 0;
  let lastGrowthAt;
  let lastPublishedAt = windowStartedAt;
  let pending = false;
  let timer;
  let stopped = false;

  function broadcast(at) {
    lastPublishedAt = at;
    pending = false;
    publish(progress);
  }

  function arm(at) {
    cancel(timer);
    const broadcastAt = pending ? lastPublishedAt + BROADCAST_INTERVAL_MS : Infinity;
    const expiryAt = progress.bytesPerSecond !== undefined ? lastGrowthAt + SPEED_EXPIRY_MS : Infinity;
    const deadline = Math.min(broadcastAt, expiryAt);
    if (!Number.isFinite(deadline)) return;
    timer = schedule(() => {
      const time = now();
      if (time >= expiryAt) {
        progress = { ...progress, bytesPerSecond: undefined };
        pending = true;
      }
      if (pending && time >= lastPublishedAt + BROADCAST_INTERVAL_MS) broadcast(time);
      arm(time);
    }, Math.max(1, Math.ceil(deadline - at)));
    timer?.unref?.();
  }

  function observe(sample) {
    if (stopped) return;
    const at = now();
    const previous = progress;
    const reportedBytes = nonnegative(sample?.transferred);
    const total = nonnegative(sample?.total) || undefined;
    // Each SDK transfer attempt has a fixed total. A fast full download may already
    // have moved more bytes by the time it reports its first sample.
    const fallback = reportedBytes !== undefined && observedTotal > 0 && total > observedTotal * 1.15;
    if (!fallback && (previous.downloadStage === 'verifying'
        || (previous.isFallbackFull && total < observedTotal / 1.15))) return;
    if (total !== undefined) observedTotal = total;
    if (fallback) lastGrowthAt = undefined;

    const baseline = fallback ? 0 : previous.transferredBytes;
    const transferred = Math.max(baseline, reportedBytes ?? 0);
    const delta = transferred - baseline;
    const rateExpired = lastGrowthAt !== undefined && at - lastGrowthAt >= SPEED_EXPIRY_MS;
    let rate = fallback || rateExpired ? undefined : previous.bytesPerSecond;
    if (fallback || rateExpired) {
      windowStartedAt = at;
      windowBytes = 0;
    }
    if (delta > 0) {
      if (lastGrowthAt === undefined && sample.bytesPerSecond > 0) {
        rate = nonnegative(sample.bytesPerSecond);
      }
      lastGrowthAt = at;
      windowBytes += delta;
    }
    if (at - windowStartedAt >= SAMPLE_WINDOW_MS) {
      if (windowBytes > 0) {
        const instantaneous = windowBytes * 1000 / (at - windowStartedAt);
        rate = rate === undefined ? instantaneous : EMA_WEIGHT * instantaneous + (1 - EMA_WEIGHT) * rate;
      }
      windowStartedAt = at;
      windowBytes = 0;
    }

    const reportedPercent = total === undefined
      ? undefined
      : reportedBytes === undefined ? nonnegative(sample?.percent) : reportedBytes / total * 100;
    const verifying = reportedPercent >= 99.95 || (total !== undefined && transferred >= total);
    const percent = verifying
      ? 100
      : Math.max(fallback ? 0 : previous.percent, Math.round((reportedPercent ?? 0) * 10) / 10);
    const downloadStage = verifying ? 'verifying'
      : transferred > 0 || percent > 0 || fallback ? 'downloading' : previous.downloadStage;
    const transferTotal = total ?? (downloadStage === 'connecting' ? packageSizeBytes : undefined);

    progress = {
      percent,
      transferredBytes: verifying && transferTotal !== undefined ? transferTotal : transferred,
      totalBytes: transferTotal,
      bytesPerSecond: verifying ? undefined : rate,
      downloadStage,
      packageSizeBytes,
      isFallbackFull: previous.isFallbackFull || fallback,
    };

    pending = true;
    if (fallback || downloadStage !== previous.downloadStage || at - lastPublishedAt >= BROADCAST_INTERVAL_MS) {
      broadcast(at);
    }
    arm(at);
  }

  return {
    get progress() { return progress; },
    observe,
    start: () => broadcast(now()),
    stop: () => {
      stopped = true;
      cancel(timer);
    },
  };
}
