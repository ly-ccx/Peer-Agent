/**
 * Bounded LRU cache and offscreen canvas downscaler for image attachment thumbnails.
 *
 * Avoids repeatedly re-decoding multi-MB base64 data URLs inside compact composer/message
 * thumbnails on every keystroke or layout invalidation. Full-resolution originals remain
 * untouched for lightbox previews and message submission.
 */

/** Covers 2x/3x DPR for both 64px Bot composer and 88px classic thread thumbnails. */
export const ATTACHMENT_THUMB_EDGE_PX = 360;
/** Small data URLs (<= 64KB) render directly without offscreen canvas work. */
export const ATTACHMENT_THUMB_SKIP_BYTES = 64 * 1024;
/** Bounded LRU capacity to prevent unbounded memory growth over long sessions. */
export const ATTACHMENT_THUMB_MAX_ENTRIES = 200;
const ATTACHMENT_THUMB_JPEG_QUALITY = 0.72;

interface AttachmentThumbEntry {
  readonly source: string;
  readonly thumbnail: string;
}

const thumbCache = new Map<string, AttachmentThumbEntry>();
const thumbInflight = new Map<string, { readonly source: string; readonly promise: Promise<string> }>();

export function estimateDataUrlBytes(dataUrl: string): number {
  const comma = dataUrl.indexOf(',');
  if (comma < 0) return dataUrl.length;
  // base64 encodes 3 bytes into 4 characters.
  return Math.floor(((dataUrl.length - comma - 1) * 3) / 4);
}

export function shouldDownscaleAttachmentThumb(dataUrl: string): boolean {
  return dataUrl.startsWith('data:image/') && estimateDataUrlBytes(dataUrl) > ATTACHMENT_THUMB_SKIP_BYTES;
}

function writeThumbCache(attachmentId: string, entry: AttachmentThumbEntry): void {
  if (thumbCache.has(attachmentId)) thumbCache.delete(attachmentId);
  thumbCache.set(attachmentId, entry);
  while (thumbCache.size > ATTACHMENT_THUMB_MAX_ENTRIES) {
    const oldest = thumbCache.keys().next().value;
    if (oldest === undefined) break;
    thumbCache.delete(oldest);
  }
}

/**
 * Synchronous lookup for a ready thumbnail URL:
 * - Small or non-data:image/ URLs return `source` immediately without occupying LRU space.
 * - Cached large images refresh LRU recency and return their downscaled thumbnail.
 * - Cache misses return null so callers can kick off `loadAttachmentThumb`.
 */
export function getCachedAttachmentThumb(attachmentId: string, source: string): string | null {
  if (!source) return null;
  if (!shouldDownscaleAttachmentThumb(source)) return source;
  const cached = thumbCache.get(attachmentId);
  if (!cached || cached.source !== source) return null;
  thumbCache.delete(attachmentId);
  thumbCache.set(attachmentId, cached);
  return cached.thumbnail;
}

export function invalidateAttachmentThumb(attachmentId: string): void {
  thumbCache.delete(attachmentId);
  thumbInflight.delete(attachmentId);
}

function downscaleDataUrl(dataUrl: string): Promise<{ readonly thumbnail: string; readonly cacheable: boolean }> {
  return new Promise((resolve) => {
    if (!shouldDownscaleAttachmentThumb(dataUrl)) {
      resolve({ thumbnail: dataUrl, cacheable: false });
      return;
    }
    if (typeof Image !== 'function' || typeof document === 'undefined' || typeof document.createElement !== 'function') {
      resolve({ thumbnail: dataUrl, cacheable: false });
      return;
    }
    const img = new Image();
    img.onload = () => {
      try {
        const srcW = img.naturalWidth || 1;
        const srcH = img.naturalHeight || 1;
        const scale = Math.min(1, ATTACHMENT_THUMB_EDGE_PX / Math.max(srcW, srcH));
        if (scale >= 1) {
          resolve({ thumbnail: dataUrl, cacheable: true });
          return;
        }
        const w = Math.max(1, Math.round(srcW * scale));
        const h = Math.max(1, Math.round(srcH * scale));
        const canvas = document.createElement('canvas');
        canvas.width = w;
        canvas.height = h;
        const ctx = canvas.getContext('2d');
        if (!ctx) {
          resolve({ thumbnail: dataUrl, cacheable: false });
          return;
        }
        ctx.drawImage(img, 0, 0, w, h);
        const out = canvas.toDataURL('image/jpeg', ATTACHMENT_THUMB_JPEG_QUALITY);
        if (typeof out === 'string' && out.startsWith('data:image/')) {
          resolve({ thumbnail: out, cacheable: true });
          return;
        }
        resolve({ thumbnail: dataUrl, cacheable: false });
      } catch {
        resolve({ thumbnail: dataUrl, cacheable: false });
      }
    };
    img.onerror = () => resolve({ thumbnail: dataUrl, cacheable: false });
    img.src = dataUrl;
  });
}

/**
 * Downscales large (> 64KB) `data:image/` URLs on an offscreen canvas and stores them in a
 * bounded LRU cache keyed by `(attachmentId, source)`. Failures silently fall back to `source`.
 */
export function loadAttachmentThumb(attachmentId: string, source: string): Promise<string> {
  if (!source) return Promise.resolve('');
  const cached = getCachedAttachmentThumb(attachmentId, source);
  if (cached) return Promise.resolve(cached);
  const existing = thumbInflight.get(attachmentId);
  if (existing && existing.source === source) return existing.promise;

  let entry: { readonly source: string; readonly promise: Promise<string> };
  const promise = downscaleDataUrl(source).then(({ thumbnail, cacheable }) => {
    if (cacheable && thumbInflight.get(attachmentId) === entry) {
      writeThumbCache(attachmentId, { source, thumbnail });
    }
    return thumbnail;
  }).finally(() => {
    if (thumbInflight.get(attachmentId) === entry) {
      thumbInflight.delete(attachmentId);
    }
  });
  entry = { source, promise };
  thumbInflight.set(attachmentId, entry);
  return promise;
}

export function __resetAttachmentThumbCacheForTests(): void {
  thumbCache.clear();
  thumbInflight.clear();
}

export function __getAttachmentThumbCacheSizeForTests(): number {
  return thumbCache.size;
}
