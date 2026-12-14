import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ATTACHMENT_THUMB_EDGE_PX,
  ATTACHMENT_THUMB_MAX_ENTRIES,
  ATTACHMENT_THUMB_SKIP_BYTES,
  __getAttachmentThumbCacheSizeForTests,
  __resetAttachmentThumbCacheForTests,
  estimateDataUrlBytes,
  getCachedAttachmentThumb,
  invalidateAttachmentThumb,
  loadAttachmentThumb,
  shouldDownscaleAttachmentThumb,
} from './attachmentThumbCache.ts';

function makeDataUrl(approxBytes: number, tag = '0', mime = 'image/png'): string {
  const base64Chars = Math.ceil((approxBytes * 4) / 3);
  const body = `${tag}${'A'.repeat(Math.max(1, base64Chars - tag.length))}`;
  return `data:${mime};base64,${body}`;
}

interface MockCanvasState {
  imageLoads: number;
  canvasCreations: number;
  lastSize: { width: number; height: number } | null;
  lastToDataUrlArgs: readonly unknown[] | null;
  naturalWidth: number;
  naturalHeight: number;
  failImage: boolean;
  failContext: boolean;
  failToDataUrl: boolean;
}

function withMockBrowserImage(
  options: Partial<Pick<MockCanvasState, 'naturalWidth' | 'naturalHeight' | 'failImage' | 'failContext' | 'failToDataUrl'>> = {},
) {
  const state: MockCanvasState = {
    imageLoads: 0,
    canvasCreations: 0,
    lastSize: null,
    lastToDataUrlArgs: null,
    naturalWidth: options.naturalWidth ?? 1440,
    naturalHeight: options.naturalHeight ?? 720,
    failImage: options.failImage ?? false,
    failContext: options.failContext ?? false,
    failToDataUrl: options.failToDataUrl ?? false,
  };

  const originalImage = globalThis.Image;
  const originalDocument = globalThis.document;

  class MockImage {
    naturalWidth = state.naturalWidth;
    naturalHeight = state.naturalHeight;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    set src(value: string) {
      state.imageLoads += 1;
      queueMicrotask(() => {
        if (state.failImage || !value) this.onerror?.();
        else this.onload?.();
      });
    }
  }

  const mockDocument = {
    createElement(tag: string) {
      assert.equal(tag, 'canvas');
      state.canvasCreations += 1;
      const canvas = {
        width: 0,
        height: 0,
        getContext(kind: string) {
          assert.equal(kind, '2d');
          if (state.failContext) return null;
          return {
            drawImage(_img: unknown, _x: number, _y: number, w: number, h: number) {
              state.lastSize = { width: w, height: h };
            },
          };
        },
        toDataURL(...args: unknown[]) {
          state.lastToDataUrlArgs = args;
          if (state.failToDataUrl) throw new Error('canvas tainted');
          return `data:image/jpeg;base64,THUMB_${canvas.width}x${canvas.height}_${state.canvasCreations}`;
        },
      };
      return canvas;
    },
  };

  Object.defineProperty(globalThis, 'Image', { value: MockImage, configurable: true, writable: true });
  Object.defineProperty(globalThis, 'document', { value: mockDocument, configurable: true, writable: true });

  return {
    state,
    restore() {
      Object.defineProperty(globalThis, 'Image', { value: originalImage, configurable: true, writable: true });
      Object.defineProperty(globalThis, 'document', { value: originalDocument, configurable: true, writable: true });
    },
  };
}

test('small data URLs bypass offscreen canvas and do not consume LRU cache slots', async () => {
  __resetAttachmentThumbCacheForTests();
  const mock = withMockBrowserImage();
  try {
    const small = makeDataUrl(1024, 'small');
    assert.ok(estimateDataUrlBytes(small) <= ATTACHMENT_THUMB_SKIP_BYTES);
    assert.equal(shouldDownscaleAttachmentThumb(small), false);
    assert.equal(getCachedAttachmentThumb('att-small', small), small);
    assert.equal(await loadAttachmentThumb('att-small', small), small);
    assert.equal(mock.state.imageLoads, 0);
    assert.equal(mock.state.canvasCreations, 0);
    assert.equal(__getAttachmentThumbCacheSizeForTests(), 0);
  } finally {
    mock.restore();
    __resetAttachmentThumbCacheForTests();
  }
});

test('large data URLs downscale once to <= 360px JPEG, deduplicate inflight reads, and hit cache by (id, source)', async () => {
  __resetAttachmentThumbCacheForTests();
  const mock = withMockBrowserImage({ naturalWidth: 1440, naturalHeight: 720 });
  try {
    const large = makeDataUrl(96 * 1024, 'large-a');
    assert.equal(shouldDownscaleAttachmentThumb(large), true);
    assert.equal(getCachedAttachmentThumb('att-1', large), null);

    const [first, second] = await Promise.all([
      loadAttachmentThumb('att-1', large),
      loadAttachmentThumb('att-1', large),
    ]);
    assert.equal(first, second);
    assert.equal(first, `data:image/jpeg;base64,THUMB_${ATTACHMENT_THUMB_EDGE_PX}x180_1`);
    assert.deepEqual(mock.state.lastSize, { width: ATTACHMENT_THUMB_EDGE_PX, height: 180 });
    assert.deepEqual(mock.state.lastToDataUrlArgs, ['image/jpeg', 0.72]);
    assert.equal(mock.state.imageLoads, 1, 'concurrent calls share one downscale job');
    assert.equal(mock.state.canvasCreations, 1);
    assert.equal(getCachedAttachmentThumb('att-1', large), first);
    assert.equal(await loadAttachmentThumb('att-1', large), first);
    assert.equal(mock.state.imageLoads, 1, 'cached thumbnail never decodes original again');

    // Same attachment id with a different source must miss cache and downscale the new source.
    const replaced = makeDataUrl(96 * 1024, 'large-b');
    assert.equal(getCachedAttachmentThumb('att-1', replaced), null);
    const nextThumb = await loadAttachmentThumb('att-1', replaced);
    assert.equal(nextThumb, `data:image/jpeg;base64,THUMB_${ATTACHMENT_THUMB_EDGE_PX}x180_2`);
    assert.equal(mock.state.imageLoads, 2);

    invalidateAttachmentThumb('att-1');
    assert.equal(getCachedAttachmentThumb('att-1', replaced), null);
    assert.equal(__getAttachmentThumbCacheSizeForTests(), 0);
  } finally {
    mock.restore();
    __resetAttachmentThumbCacheForTests();
  }
});

test('thumbnail cache enforces a bounded LRU capacity and refreshes recency on hits', async () => {
  __resetAttachmentThumbCacheForTests();
  const mock = withMockBrowserImage({ naturalWidth: 800, naturalHeight: 800 });
  try {
    const sources: string[] = [];
    for (let i = 0; i < ATTACHMENT_THUMB_MAX_ENTRIES; i += 1) {
      const src = makeDataUrl(70 * 1024, `img-${i}-`);
      sources.push(src);
      await loadAttachmentThumb(`att-${i}`, src);
    }
    assert.equal(__getAttachmentThumbCacheSizeForTests(), ATTACHMENT_THUMB_MAX_ENTRIES);

    // Touch att-0 so att-1 becomes the least-recently-used entry.
    assert.ok(getCachedAttachmentThumb('att-0', sources[0]!));

    const extra = makeDataUrl(70 * 1024, 'img-overflow-');
    await loadAttachmentThumb('att-overflow', extra);

    assert.equal(__getAttachmentThumbCacheSizeForTests(), ATTACHMENT_THUMB_MAX_ENTRIES);
    assert.ok(getCachedAttachmentThumb('att-0', sources[0]!), 'recently accessed entry must remain cached');
    assert.equal(getCachedAttachmentThumb('att-1', sources[1]!), null, 'least-recently-used entry must be evicted');
    assert.ok(getCachedAttachmentThumb('att-overflow', extra));
  } finally {
    mock.restore();
    __resetAttachmentThumbCacheForTests();
  }
});

test('downscale failures silently fall back to the original dataUrl without poisoning the cache', async () => {
  for (const mode of ['failImage', 'failContext', 'failToDataUrl'] as const) {
    __resetAttachmentThumbCacheForTests();
    const mock = withMockBrowserImage({ [mode]: true });
    try {
      const large = makeDataUrl(80 * 1024, mode);
      const result = await loadAttachmentThumb(`att-${mode}`, large);
      assert.equal(result, large, `${mode} must silently fall back to original source`);
      assert.equal(__getAttachmentThumbCacheSizeForTests(), 0, `${mode} must not poison LRU cache`);
    } finally {
      mock.restore();
      __resetAttachmentThumbCacheForTests();
    }
  }
});
