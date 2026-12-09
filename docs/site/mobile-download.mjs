export const ANDROID_RELEASES_FALLBACK = 'https://github.com/ly-ccx/Peer-Agent/releases';

const PREVIEW_TAG = /^v\d+\.\d+\.\d+(?:-(?:alpha|beta|rc)\.\d+)?$/;

/** Direct APK for the published preview, or the releases index when the manifest has no honest tag. */
export function androidApkUrl(manifest) {
  const tag = manifest?.latest?.beta;
  if (typeof tag !== 'string' || !PREVIEW_TAG.test(tag)) return ANDROID_RELEASES_FALLBACK;
  return `https://github.com/ly-ccx/Peer-Agent/releases/download/${tag}/Peer-Mobile-${tag.slice(1)}-android.apk`;
}
