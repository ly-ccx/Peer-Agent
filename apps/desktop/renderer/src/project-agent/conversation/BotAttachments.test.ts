import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import * as thumbCache from '../../chat/state/attachmentThumbCache.ts';
import type { ChatAttachment } from '../../chat/state/types';

const requireDesktop = createRequire(new URL('../../../../package.json', import.meta.url));
const { parse: parseCss } = createRequire(requireDesktop.resolve('vite/package.json'))('postcss');

type ElementNode = ReactElement<{ children?: ReactNode; [key: string]: unknown }>;

function elements(node: ReactNode): ElementNode[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (node === null || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as ElementNode;
  return [element, ...elements(element.props.children)];
}

function makeLargeDataUrl(tag: string): string {
  return `data:image/png;base64,${tag}${'A'.repeat(100_000)}`;
}

interface HookInstance {
  readonly states: unknown[];
  readonly effects: Array<{ deps?: readonly unknown[]; fn: () => void | (() => void); cleanup?: () => void }>;
  readonly executedEffects: Set<unknown>;
  stateIndex: number;
  effectIndex: number;
}

function createInstance(): HookInstance {
  return { states: [], effects: [], executedEffects: new Set(), stateIndex: 0, effectIndex: 0 };
}

function depsChanged(prev?: readonly unknown[], next?: readonly unknown[]) {
  if (!prev || !next || prev.length !== next.length) return true;
  return prev.some((value, index) => !Object.is(value, next[index]));
}

function mountBotAttachments(options: {
  readonly attachments: readonly ChatAttachment[];
  readonly workspaceId?: string;
  readonly onRemove?: (id: string) => void;
  readonly thumbOverride?: Partial<typeof thumbCache>;
}) {
  const i18n = createI18n('zh-CN');
  const instances = new Map<string, HookInstance>();
  let activeInstance: HookInstance | null = null;
  let dirty = false;

  const getInstance = (key: string) => {
    let instance = instances.get(key);
    if (!instance) {
      instance = createInstance();
      instances.set(key, instance);
    }
    return instance;
  };

  const icons = { PeerIcon: ({ name }: { name: string }) => jsxRuntime.jsx('svg', { 'data-icon': name }) };
  const exports: Record<string, any> = {};
  const source = readFileSync(new URL('./BotAttachments.tsx', import.meta.url), 'utf8');

  runInNewContext(ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, {
    exports,
    require(id: string) {
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react') {
        return {
          memo: (component: unknown) => ({ $$memo: true, type: component }),
          useMemo: (read: () => unknown) => read(),
          useState: (initial: unknown) => {
            const inst = activeInstance!;
            const idx = inst.stateIndex++;
            if (!(idx in inst.states)) inst.states[idx] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
            const setState = (next: unknown) => {
              const prev = inst.states[idx];
              const value = typeof next === 'function' ? (next as (cur: unknown) => unknown)(prev) : next;
              if (!Object.is(prev, value)) {
                inst.states[idx] = value;
                dirty = true;
              }
            };
            return [inst.states[idx], setState];
          },
          useEffect: (fn: () => void | (() => void), deps?: readonly unknown[]) => {
            const inst = activeInstance!;
            const idx = inst.effectIndex++;
            const prev = inst.effects[idx];
            if (!prev || depsChanged(prev.deps, deps)) {
              inst.effects[idx] = { deps, fn, cleanup: prev?.cleanup };
            }
          },
        };
      }
      if (id === '../../chat/state/attachmentThumbCache') return { ...thumbCache, ...options.thumbOverride };
      if (id === '../../chat/state/inputImagePreview') {
        return {
          inputImageReference: (attachment: ChatAttachment, workspaceId?: string) => (
            workspaceId && attachment.kind === 'image' && attachment.blobDigest
              ? { workspaceId, blobDigest: attachment.blobDigest, mimeType: attachment.mimeType }
              : undefined
          ),
          loadInputImageDataUrl: async () => null,
        };
      }
      if (id === '../../ui/resources/useResourceState') {
        return { useResourceRead: () => ({ value: null, loaded: true, error: null }) };
      }
      if (id === '../../chat/components/thread/ImageLightbox') {
        return {
          ImageLightbox: (props: Record<string, unknown>) => jsxRuntime.jsx('div', { 'data-lightbox': true, ...props }),
          imageLightboxSourceFromAttachment: (attachment: ChatAttachment, workspaceId?: string) => ({
            path: attachment.filePath ?? attachment.name,
            name: attachment.name,
            dataUrl: attachment.dataUrl,
            inputImage: workspaceId && attachment.blobDigest
              ? { workspaceId, blobDigest: attachment.blobDigest, mimeType: attachment.mimeType }
              : undefined,
          }),
        };
      }
      if (id === '../../chat/state/localImagePreview') {
        return { getCachedLocalImageDataUrl: () => null, loadLocalImageDataUrl: async () => null };
      }
      if (id === '../../app/components/Overlay') return { Overlay: () => null };
      if (id === '../../chat/state/format') return { formatBytes: (bytes: number) => `${bytes} B` };
      if (id === '../../ui/icons') return icons;
      throw new Error(`Unexpected module: ${id}`);
    },
  });

  const rootComponent = exports.BotAttachments.type as (props: Record<string, unknown>) => ReactNode;

  function expand(node: ReactNode, pathKey: string): ReactNode {
    if (Array.isArray(node)) return node.map((child, idx) => expand(child, `${pathKey}.${idx}`));
    if (node === null || typeof node !== 'object' || !('props' in node)) return node;
    const element = node as ElementNode;
    if (typeof element.type === 'object' && element.type && (element.type as { $$memo?: boolean }).$$memo) {
      const fn = (element.type as { type: (props: Record<string, unknown>) => ReactNode }).type;
      const inst = getInstance(`${pathKey}:${String(element.props.attachmentId ?? element.key ?? '')}`);
      inst.stateIndex = 0;
      inst.effectIndex = 0;
      const prev = activeInstance;
      activeInstance = inst;
      const rendered = fn(element.props as Record<string, unknown>);
      activeInstance = prev;
      return expand(rendered, `${pathKey}:memo`);
    }
    if (typeof element.type === 'function') {
      const rendered = (element.type as (props: Record<string, unknown>) => ReactNode)(element.props as Record<string, unknown>);
      return expand(rendered, `${pathKey}:fn`);
    }
    if (element.props.children !== undefined) {
      return {
        ...element,
        props: { ...element.props, children: expand(element.props.children, pathKey) },
      };
    }
    return element;
  }

  let tree: ReactNode = null;

  function flush() {
    for (let pass = 0; pass < 8; pass += 1) {
      dirty = false;
      const rootInst = getInstance('root');
      rootInst.stateIndex = 0;
      rootInst.effectIndex = 0;
      activeInstance = rootInst;
      const raw = rootComponent({
        attachments: options.attachments,
        workspaceId: options.workspaceId,
        i18n,
        onRemove: options.onRemove,
      });
      activeInstance = null;
      tree = expand(raw, 'root');
      for (const inst of instances.values()) {
        for (const entry of inst.effects) {
          if (inst.executedEffects.has(entry.fn)) continue;
          inst.executedEffects.add(entry.fn);
          entry.cleanup?.();
          const cleanup = entry.fn();
          entry.cleanup = typeof cleanup === 'function' ? cleanup : undefined;
        }
      }
      if (!dirty) break;
    }
  }

  flush();

  return {
    exports,
    flush,
    get tree() {
      return tree;
    },
    elements: () => elements(tree),
  };
}

test('composer BotAttachments uses eager+sync decoding, downscaled thumb cache, and preserves original dataUrl in ImageLightbox', async () => {
  thumbCache.__resetAttachmentThumbCacheForTests();
  const originalDataUrl = makeLargeDataUrl('hero-photo');
  const downscaledThumb = 'data:image/jpeg;base64,DOWNSCALED_THUMB_360';
  let resolveThumb!: (value: string) => void;
  let loadCalls = 0;
  let cachedThumb: string | null = null;

  const attachment: ChatAttachment = {
    id: 'att-hero',
    kind: 'image',
    name: 'screenshot.png',
    mimeType: 'image/png',
    size: 1_800_000,
    dataUrl: originalDataUrl,
  };

  const harness = mountBotAttachments({
    attachments: [attachment],
    onRemove: () => {},
    thumbOverride: {
      getCachedAttachmentThumb: () => cachedThumb,
      loadAttachmentThumb: () => {
        loadCalls += 1;
        return new Promise<string>((resolve) => {
          resolveThumb = (value) => {
            cachedThumb = value;
            resolve(value);
          };
        });
      },
    },
  });

  // Before downscale finishes, composer preview still renders eagerly + synchronously (no lazy/async flash).
  let img = harness.elements().find(node => node.type === 'img');
  assert.ok(img);
  assert.equal(img.props.src, originalDataUrl);
  assert.equal(img.props.loading, 'eager');
  assert.equal(img.props.decoding, 'sync');
  assert.equal(loadCalls, 1);

  // Once offscreen downscaling finishes, the thumbnail switches to the tiny cached JPEG.
  resolveThumb(downscaledThumb);
  await Promise.resolve();
  await Promise.resolve();
  harness.flush();

  img = harness.elements().find(node => node.type === 'img');
  assert.ok(img);
  assert.equal(img.props.src, downscaledThumb);
  assert.equal(img.props.loading, 'eager');
  assert.equal(img.props.decoding, 'sync');

  // Clicking the thumbnail opens ImageLightbox with the full original dataUrl, never the downscaled thumb.
  const previewButton = harness.elements().find(node => node.props.className === 'bot-attachment-image');
  assert.ok(previewButton);
  (previewButton.props.onClick as () => void)();
  harness.flush();

  const lightbox = harness.elements().find(node => node.props['data-lightbox'] === true);
  assert.ok(lightbox, 'clicking thumbnail must open ImageLightbox');
  assert.equal((lightbox.props.source as { dataUrl?: string }).dataUrl, originalDataUrl);
  assert.equal(attachment.dataUrl, originalDataUrl, 'original attachment object must not be mutated');
});

test('BotAttachments falls back to original dataUrl if a cached downscaled thumbnail fails to decode', () => {
  const originalDataUrl = makeLargeDataUrl('fallback-photo');
  const brokenThumb = 'data:image/jpeg;base64,CORRUPT_THUMB';
  let invalidatedId: string | null = null;
  let cached: string | null = brokenThumb;

  const harness = mountBotAttachments({
    attachments: [{
      id: 'att-fallback',
      kind: 'image',
      name: 'photo.png',
      mimeType: 'image/png',
      size: 512_000,
      dataUrl: originalDataUrl,
    }],
    onRemove: () => {},
    thumbOverride: {
      getCachedAttachmentThumb: () => cached,
      invalidateAttachmentThumb: (id: string) => {
        invalidatedId = id;
        cached = null;
      },
      loadAttachmentThumb: async () => originalDataUrl,
    },
  });

  let img = harness.elements().find(node => node.type === 'img');
  assert.equal(img?.props.src, brokenThumb);

  (img?.props.onError as () => void)();
  harness.flush();

  assert.equal(invalidatedId, 'att-fallback');
  img = harness.elements().find(node => node.type === 'img');
  assert.equal(img?.props.src, originalDataUrl, 'broken thumbnail must recover to original dataUrl');
});

test('history BotAttachments reuses cached downscaled thumbnails with eager+sync decoding', () => {
  const originalDataUrl = makeLargeDataUrl('history-photo');
  const cachedThumb = 'data:image/jpeg;base64,CACHED_HISTORY_THUMB';

  const harness = mountBotAttachments({
    attachments: [{
      id: 'att-history',
      kind: 'image',
      name: 'history.png',
      mimeType: 'image/png',
      size: 900_000,
      dataUrl: originalDataUrl,
    }],
    thumbOverride: {
      getCachedAttachmentThumb: () => cachedThumb,
      loadAttachmentThumb: async () => {
        throw new Error('cached thumbnail must not trigger another downscale');
      },
    },
  });

  const img = harness.elements().find(node => node.type === 'img');
  assert.ok(img);
  assert.equal(img.props.src, cachedThumb);
  assert.equal(img.props.loading, 'eager');
  assert.equal(img.props.decoding, 'sync');
});

test('BotAttachments memoizes BotImageThumbnail with primitive props, AttachmentStrip shares attachmentThumbCache, and bot-conversation.css isolates .bot-attachment.image', () => {
  const botAttachmentsSource = readFileSync(new URL('./BotAttachments.tsx', import.meta.url), 'utf8');
  const stripSource = readFileSync(new URL('../../chat/components/thread/AttachmentStrip.tsx', import.meta.url), 'utf8');
  const cssSource = readFileSync(new URL('../styles/bot-conversation.css', import.meta.url), 'utf8');

  assert.match(botAttachmentsSource, /const BotImageThumbnail = memo\(function BotImageThumbnail/);
  assert.match(botAttachmentsSource, /attachmentThumbCache/);
  assert.doesNotMatch(botAttachmentsSource, /loading="lazy"\s+decoding="async"/);
  assert.match(stripSource, /from '\.\.\/\.\.\/state\/attachmentThumbCache'/);
  assert.doesNotMatch(stripSource, /new Map<string,\s*\{\s*source:\s*string;\s*thumbnail:\s*string\s*\}>/);

  const root = parseCss(cssSource);
  let imageCardDecls: Map<string, string> | null = null;
  let imageImgDecls: Map<string, string> | null = null;

  root.walkRules((rule: { selector: string; walkDecls: (fn: (decl: { prop: string; value: string; parent: unknown }) => void) => void }) => {
    const selector = rule.selector.replace(/\s+/g, ' ').trim();
    const decls = new Map<string, string>();
    rule.walkDecls((decl) => {
      if (decl.parent === rule) decls.set(decl.prop, decl.value);
    });
    if (selector === '.bot-attachment.image') imageCardDecls = decls;
    if (selector === '.bot-attachment-image img') imageImgDecls = decls;
  });

  assert.ok(imageCardDecls, 'Missing .bot-attachment.image rule in bot-conversation.css');
  assert.equal((imageCardDecls as Map<string, string>).get('contain'), 'layout paint');
  assert.ok((imageCardDecls as Map<string, string>).get('overflow-clip-margin'), '.bot-attachment.image must preserve remove button and focus ring via overflow-clip-margin');
  assert.ok(imageImgDecls, 'Missing .bot-attachment-image img rule in bot-conversation.css');
  assert.equal((imageImgDecls as Map<string, string>).get('contain'), 'paint');
});
