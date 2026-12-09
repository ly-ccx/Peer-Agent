export const ANDROID_RELEASES_FALLBACK = 'https://github.com/ly-ccx/Peer-Agent/releases';
export const IOS_SOURCE_FALLBACK = 'https://github.com/ly-ccx/Peer-Agent/tree/PeerAgent/dev/0.1.0/apps/mobile-ios';

const PREVIEW_TAG = /^v\d+\.\d+\.\d+(?:-(?:alpha|beta|rc)\.\d+)?$/;

function previewTag(manifest) {
  const tag = manifest?.latest?.beta;
  return typeof tag === 'string' && PREVIEW_TAG.test(tag) ? tag : null;
}

/** Direct APK for the published preview, or the releases index when the manifest has no honest tag. */
export function androidApkUrl(manifest) {
  const tag = previewTag(manifest);
  if (!tag) return ANDROID_RELEASES_FALLBACK;
  return `https://github.com/ly-ccx/Peer-Agent/releases/download/${tag}/Peer-Mobile-${tag.slice(1)}-android.apk`;
}

/** iOS sources for the published preview. `main` does not contain the mobile app. */
export function iosSourceUrl(manifest) {
  const tag = previewTag(manifest);
  if (!tag) return IOS_SOURCE_FALLBACK;
  return `https://github.com/ly-ccx/Peer-Agent/tree/${tag}/apps/mobile-ios`;
}
