import { createLocalImageProvider } from '../host-runtime/local-image-provider.mjs';
import { decodeDesktopImage } from './local-image-decoder.mjs';

export function createDesktopLocalImageProvider(options = {}) {
  return createLocalImageProvider({ ...options, decodeImage: options.decodeImage || decodeDesktopImage });
}
