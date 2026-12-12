import { createLocalImageProvider } from '../host-runtime/index.mjs';
import { decodeDesktopImage } from './local-image-decoder.mjs';

export function createDesktopLocalImageProvider(options = {}) {
  return createLocalImageProvider({ ...options, decodeImage: options.decodeImage || decodeDesktopImage });
}
