export const ANDROID_RELEASES_FALLBACK = 'https://github.com/ly-ccx/Peer-Agent/releases';
export const IOS_SOURCE_FALLBACK = 'https://github.com/ly-ccx/Peer-Agent/tree/main/apps/mobile-ios';

const RELEASE_TAG = /^v(\d+)\.(\d+)\.(\d+)(?:-(?:alpha|beta|rc)\.\d+)?$/;

function mobileReleaseTag(manifest) {
  const stable = manifest?.latest?.stable;
  const stableMatch = typeof stable === 'string' ? RELEASE_TAG.exec(stable) : null;
  if (stableMatch && (Number(stableMatch[1]) > 0 || Number(stableMatch[2]) >= 1)) {
    return stable;
  }
  const beta = manifest?.latest?.beta;
  return typeof beta === 'string' && RELEASE_TAG.test(beta) ? beta : null;
}

/** Direct APK for the published mobile-capable release, or the releases index when unavailable. */
export function androidApkUrl(manifest) {
  const tag = mobileReleaseTag(manifest);
  if (!tag) return ANDROID_RELEASES_FALLBACK;
  return `https://github.com/ly-ccx/Peer-Agent/releases/download/${tag}/Peer-Mobile-${tag.slice(1)}-android.apk`;
}

/** iOS sources for the published release tag, falling back to main. */
export function iosSourceUrl(manifest) {
  const tag = mobileReleaseTag(manifest);
  if (!tag) return IOS_SOURCE_FALLBACK;
  return `https://github.com/ly-ccx/Peer-Agent/tree/${tag}/apps/mobile-ios`;
}
