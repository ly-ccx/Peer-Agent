import { parseInlineEntityHref } from '@peer-agent/protocol';
import type { EntityLinks } from './EntityLinkContext';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as React from 'react';
import * as jsx from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { DocumentPreviewContext, LocalDocumentRenderingContext } from './DocumentPreviewContext.ts';
import * as references from './documentReference.ts';
import * as links from './inlineMarkdownLinks.ts';
import * as stabilizer from '../../state/streamingTailStabilizer.ts';
import * as richMediaPolicy from './richMediaPolicy.ts';

const EntityLinkContext = React.createContext<EntityLinks | null>(null);

function loadModule(overrides: Record<string, unknown> = {}, globals: Record<string, unknown> = {}) {
  const modules: Record<string, unknown> = {
    '@peer-agent/protocol': { parseInlineEntityHref },
    './EntityLinkContext': { EntityLinkContext },
    react: React, 'react/jsx-runtime': jsx,
    '../../../clientApi': { clientApi: {} },
    '../thread/ImageLightbox': { ImageLightbox: () => null },
    '../../../workbench/WorkbenchContext': { useWorkbenchOptional: () => null, useWorkbenchFileActions: () => null },
    '../../state/localImagePreview': { isLocalImagePath: () => false },
    './inlineMarkdownLinks': links,
    '../../state/streamingTailStabilizer.ts': stabilizer,
    './DocumentPreviewContext': { DocumentPreviewContext, LocalDocumentRenderingContext },
    './documentReference': references,
    './RichMediaBlocks': { InlineMathView: () => null },
    './richMediaPolicy.ts': richMediaPolicy,
    '../../../ui/icons': { PeerIcon: () => React.createElement('svg') },
  };
  Object.assign(modules, overrides);
  const exports: Record<string, any> = {};
  const source = readFileSync(new URL('./InlineMarkdown.tsx', import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } }).outputText,
    { exports, ...globals, require(id: string) { if (id in modules) return modules[id]; throw Error(id); } });
  return {
    renderInlineLines: exports.renderInlineLines as (text: string, key: string) => React.ReactNode[],
    parseFilePathToken: exports.parseFilePathToken as (
      raw: string,
      options?: { readonly allowSpaces?: boolean },
    ) => { path: string; line?: number; isAbsolute: boolean } | null,
  };
}

function load(overrides: Record<string, unknown> = {}, globals: Record<string, unknown> = {}) {
  return loadModule(overrides, globals).renderInlineLines;
}

test('static document preview renders an explicit remote-image action without an eager image request', () => {
  const inline = load();
  const html = renderToStaticMarkup(React.createElement(DocumentPreviewContext.Provider, {
    value: { label: 'Open', open() {}, openUrl() {}, remoteImages: 'link', remoteImageLabel: 'Open external image' },
  }, inline('![diagram](https://example.invalid/tracker.png)', 'image')));
  assert.doesNotMatch(html, /<img|<iframe|<script|rel="preload"/);
  assert.match(html, /<button/); assert.match(html, /Open external image/); assert.match(html, /diagram/);
});

test('ordinary chat image rendering remains compatible and file line targets survive shortened labels', () => {
  const inline = load();
  assert.match(renderToStaticMarkup(React.createElement(React.Fragment, null, inline('![diagram](https://example.invalid/picture.png)', 'chat'))), /<img/);
  const html = renderToStaticMarkup(React.createElement(DocumentPreviewContext.Provider, {
    value: { label: 'Open', open() {}, resolve: () => '/repo/scripts/a.ts' },
  }, inline('`a.ts:12:4`', 'code')));
  assert.match(html, /title="Open: \/repo\/scripts\/a.ts#L12"/);
  assert.match(html, /a.ts:12:4/);
});


test('local Markdown requires an explicit action for remote images even without a scoped resolver', () => {
  const inline = load();
  const html = renderToStaticMarkup(React.createElement(LocalDocumentRenderingContext.Provider, { value: true },
    inline('![remote](https://example.invalid/tracker.png) <script>alert(1)</script> ![bad](javascript:alert(1))', 'local')));
  assert.doesNotMatch(html, /<img|<iframe|<script|rel="preload"|href="javascript:/);
  assert.match(html, /remote/);
});


test('local document rendering never probes local paths or loads local thumbnails, including effect flush', () => {
  let reads = 0; const effects: Array<() => unknown> = [];
  const inline = load({
    react: { ...React, useState: (initial: unknown) => [initial, () => {}], useEffect: (effect: () => unknown) => effects.push(effect) },
    '../../../clientApi': { clientApi: { fileExists() { reads++; return Promise.resolve({ exists: true }); } } },
    '../../state/localImagePreview': { isLocalImagePath: () => true, loadLocalImageDataUrl() { reads++; return Promise.resolve('data:image/png;base64,AA=='); } },
  });
  const html = renderToStaticMarkup(React.createElement(LocalDocumentRenderingContext.Provider, { value: true },
    inline('![local](/repo/secret.png) `/repo/private.md` [secret](file:///repo/private.md) <file:///repo/private.md>', 'local-path')));
  for (const effect of effects) effect();
  assert.ok(effects.length > 0); assert.equal(reads, 0); assert.doesNotMatch(html, /<img/);
});

test('local file:// Markdown and angle links decode safely and open via DocumentPreviewContext', () => {
  const resolved: string[] = [];
  const opened: string[] = [];
  const clicks: Array<() => void> = [];
  const wrapJsx = <T extends (...args: any[]) => any>(fn: T) => ((type: any, props: any, key: any) => {
    if (type === 'code' && props?.className === 'markdown-file-path' && typeof props.onClick === 'function') {
      clicks.push(() => props.onClick({ currentTarget: {} }));
    }
    return fn(type, props, key);
  }) as T;

  const inline = load({
    'react/jsx-runtime': { ...jsx, jsx: wrapJsx(jsx.jsx), jsxs: wrapJsx(jsx.jsxs) },
  }, {
    window: { getSelection: () => ({ type: 'Caret' }) },
  });
  const source = [
    '[demo.html](file:///Users/dev/demo.html)',
    '[a](file:///Users/dev/a%20b.md#L10-L20)',
    '[win](file:///C:/repo/a.ts#L5)',
    '[lh](file://localhost/Users/dev/local.md#L7)',
    '<file:///Users/dev/angle.html>',
  ].join(' ');

  const html = renderToStaticMarkup(React.createElement(DocumentPreviewContext.Provider, {
    value: {
      label: 'Open',
      resolve: (path: string) => {
        resolved.push(path);
        return path;
      },
      open: (target: string) => {
        opened.push(target);
      },
    },
  }, React.createElement(EntityLinkContext.Provider, {
    value: { onOpenEntity: () => assert.fail('local file routed to entity handler') },
  }, inline(source, 'file-links'))));

  assert.deepEqual(resolved, [
    '/Users/dev/demo.html',
    '/Users/dev/a b.md',
    'C:/repo/a.ts',
    '/Users/dev/local.md',
    '/Users/dev/angle.html',
  ]);
  assert.match(html, /role="link"[^>]*title="Open: \/Users\/dev\/demo\.html"[^>]*>demo\.html<\/code>/);
  assert.match(html, /role="link"[^>]*title="Open: \/Users\/dev\/a b\.md#L10"[^>]*>a<\/code>/);
  assert.match(html, /role="link"[^>]*title="Open: C:\/repo\/a\.ts#L5"[^>]*>win<\/code>/);
  assert.match(html, /role="link"[^>]*title="Open: \/Users\/dev\/local\.md#L7"[^>]*>lh<\/code>/);
  assert.match(html, /role="link"[^>]*title="Open: \/Users\/dev\/angle\.html"[^>]*>file:\/\/\/Users\/dev\/angle\.html<\/code>/);

  for (const click of clicks) click();
  assert.deepEqual(opened, [
    '/Users/dev/demo.html',
    '/Users/dev/a b.md#L10',
    'C:/repo/a.ts#L5',
    '/Users/dev/local.md#L7',
    '/Users/dev/angle.html',
  ]);
});

test('local file:// links probe decoded paths via FilePathCode in chat without DocumentPreviewContext', () => {
  const probed: string[] = [];
  const effects: Array<() => unknown> = [];
  const { renderInlineLines, parseFilePathToken } = loadModule({
    react: {
      ...React,
      useState: (initial: unknown) => [initial === null ? true : initial, () => {}],
      useEffect: (effect: () => unknown) => effects.push(effect),
    },
    '../../../clientApi': {
      clientApi: {
        fileExists(absPath: string) {
          probed.push(absPath);
          return Promise.resolve({ exists: true, isDir: false });
        },
      },
    },
  });

  assert.deepEqual({ ...parseFilePathToken('/Users/dev/a b.md#L10-L20') }, {
    path: '/Users/dev/a b.md',
    line: 10,
    isAbsolute: true,
  });
  assert.deepEqual({ ...parseFilePathToken('C:/repo/a.ts#L5') }, {
    path: 'C:/repo/a.ts',
    line: 5,
    isAbsolute: true,
  });
  assert.equal(parseFilePathToken('file:///Users/dev/demo.html'), null);
  assert.equal(parseFilePathToken('a / b'), null);
  assert.equal(parseFilePathToken('javascript:alert(1)'), null);

  const html = renderToStaticMarkup(React.createElement(
    React.Fragment,
    null,
    renderInlineLines(
      '[a](file:///Users/dev/a%20b.md#L10-L20) [win](file:///C:/repo/a.ts#L5) <file://localhost/Users/dev/demo.html>',
      'chat-file-links',
    ),
  ));
  for (const effect of effects) effect();

  assert.deepEqual(probed, ['/Users/dev/a b.md', 'C:/repo/a.ts', '/Users/dev/demo.html']);
  assert.match(html, /class="markdown-file-path"[^>]*title="在 Diff 中打开：\/Users\/dev\/a b\.md"[^>]*>a<\/code>/);
  assert.match(html, /class="markdown-file-path"[^>]*title="在 Diff 中打开：C:\/repo\/a\.ts"[^>]*>win<\/code>/);
  assert.match(html, /class="markdown-file-path"[^>]*title="在 Diff 中打开：\/Users\/dev\/demo\.html"[^>]*>file:\/\/localhost\/Users\/dev\/demo\.html<\/code>/);
});

test('unsafe file:// hosts, malformed percent encoding, and dangerous schemes stay inert', () => {
  let probes = 0;
  let resolves = 0;
  const effects: Array<() => unknown> = [];
  const inline = load({
    react: { ...React, useState: (initial: unknown) => [initial, () => {}], useEffect: (effect: () => unknown) => effects.push(effect) },
    '../../../clientApi': { clientApi: { fileExists() { probes += 1; return Promise.resolve({ exists: true }); } } },
  });

  const payload = [
    '[remote](file://evil.example/share/a.txt)',
    '<file://evil.example/share/a.txt>',
    '[bad](file:///bad%ZZ)',
    '<file:///bad%ZZ>',
    '[xss](javascript:alert(1))',
    '<javascript:alert(1)>',
    'vbscript:msgbox(1)',
    'data:text/html,<script>alert(1)</script>',
  ].join(' ');

  const chatHtml = renderToStaticMarkup(React.createElement(React.Fragment, null, inline(payload, 'unsafe-chat')));
  const previewHtml = renderToStaticMarkup(React.createElement(DocumentPreviewContext.Provider, {
    value: {
      label: 'Open',
      resolve: (path: string) => {
        resolves += 1;
        return path;
      },
      open() {},
      openUrl() {},
    },
  }, inline(payload, 'unsafe-preview')));
  for (const effect of effects) effect();

  assert.equal(probes, 0);
  assert.equal(resolves, 0);
  for (const html of [chatHtml, previewHtml]) {
    assert.doesNotMatch(html, /<a\b|role="link"|markdown-file-path|href="javascript:|href="file:/);
  }
});

test('GFM external autolinks render via MarkdownExternalLink while preserving explicit syntax precedence', () => {
  const openedUrls: string[] = [];
  const linkClicks: Array<() => void> = [];
  const wrapJsx = <T extends (...args: any[]) => any>(fn: T) => ((type: any, props: any, key: any) => {
    if (type === 'a' && typeof props?.onClick === 'function') {
      linkClicks.push(() => props.onClick({
        button: 0,
        metaKey: false,
        ctrlKey: false,
        shiftKey: false,
        altKey: false,
        preventDefault() {},
      }));
    }
    return fn(type, props, key);
  }) as T;

  const inline = load({
    'react/jsx-runtime': { ...jsx, jsx: wrapJsx(jsx.jsx), jsxs: wrapJsx(jsx.jsxs) },
  });

  const source = [
    '本地预览：http://127.0.0.1:18472/subtask-header-redesign-demo.html。',
    '括号内（http://127.0.0.1:18472/demo.html）与',
    '维基 https://en.wikipedia.org/wiki/Foo_(bar)',
    '和 (https://example.com)',
    '尖括号 <https://example.com/angle>',
    '邮箱 <mailto:peer@example.com>',
    '行内代码 `http://127.0.0.1:18472/a.html`',
    '显式链接 [预览](http://127.0.0.1:18472/explicit.html)',
    '同类显式 [https://example.com/self](https://example.com/self)',
  ].join(' ');

  const html = renderToStaticMarkup(React.createElement(DocumentPreviewContext.Provider, {
    value: {
      label: 'Open',
      open() {},
      openUrl: (url: string) => {
        openedUrls.push(url);
      },
    },
  }, inline(source, 'autolinks')));

  assert.match(html, /本地预览：<a href="http:\/\/127\.0\.0\.1:18472\/subtask-header-redesign-demo\.html" target="_blank" rel="noreferrer noopener">http:\/\/127\.0\.0\.1:18472\/subtask-header-redesign-demo\.html<\/a>。/);
  assert.match(html, /括号内（<a href="http:\/\/127\.0\.0\.1:18472\/demo\.html" target="_blank" rel="noreferrer noopener">http:\/\/127\.0\.0\.1:18472\/demo\.html<\/a>）与/);
  assert.match(html, /<a href="https:\/\/en\.wikipedia\.org\/wiki\/Foo_\(bar\)" target="_blank" rel="noreferrer noopener">https:\/\/en\.wikipedia\.org\/wiki\/Foo_\(bar\)<\/a>/);
  assert.match(html, /\(<a href="https:\/\/example\.com" target="_blank" rel="noreferrer noopener">https:\/\/example\.com<\/a>\)/);
  assert.match(html, /尖括号 <a href="https:\/\/example\.com\/angle" target="_blank" rel="noreferrer noopener">https:\/\/example\.com\/angle<\/a>/);
  assert.match(html, /邮箱 <a href="mailto:peer@example\.com" target="_blank" rel="noreferrer noopener">mailto:peer@example\.com<\/a>/);
  assert.match(html, /行内代码 <code>http:\/\/127\.0\.0\.1:18472\/a\.html<\/code>/);
  assert.match(html, /显式链接 <a href="http:\/\/127\.0\.0\.1:18472\/explicit\.html" target="_blank" rel="noreferrer noopener">预览<\/a>/);
  assert.match(html, /同类显式 <a href="https:\/\/example\.com\/self" target="_blank" rel="noreferrer noopener">https:\/\/example\.com\/self<\/a>/);
  assert.doesNotMatch(html, /<a\b[^>]*><a\b/);

  for (const click of linkClicks) click();
  assert.deepEqual(openedUrls, [
    'http://127.0.0.1:18472/subtask-header-redesign-demo.html',
    'http://127.0.0.1:18472/demo.html',
    'https://en.wikipedia.org/wiki/Foo_(bar)',
    'https://example.com',
    'https://example.com/angle',
    'http://127.0.0.1:18472/explicit.html',
    'https://example.com/self',
  ]);
});

test('Bot entity links dispatch only the four protocol references and stay inert without context', () => {
  const clicks: Array<() => void> = [];
  const trigger = {} as HTMLElement;
  const calls: string[] = [];
  const inline = load({ 'react/jsx-runtime': { ...jsx, jsx(type: React.ElementType, props: any, key: string) {
    if (type === 'button') clicks.push(() => props.onClick({ currentTarget: trigger }));
    return jsx.jsx(type, props, key);
  } } });
  const source = ['matter:504', 'mail:m', 'session:s', 'wait:w', 'javascript:evil', 'sidecar://x', 'data:x', 'matter:../x']
    .map(dest => '[label](' + dest + ')').join(' ');
  const nodes = inline('[**PR #727** `fix`](matter:m500) ' + source, 'entities');
  const plain = renderToStaticMarkup(React.createElement(React.Fragment, null, nodes));
  assert.doesNotMatch(plain, /<button|<a /);
  const html = renderToStaticMarkup(React.createElement(EntityLinkContext.Provider, {
    value: { onOpenEntity(ref, element) { assert.equal(element, trigger); calls.push(ref.kind + ':' + ref.id); } },
  }, nodes));
  assert.equal(html.match(/data-entity-kind=/g)?.length, 5);
  assert.match(html, /<strong>PR #727<\/strong> <code>fix<\/code><\/button>/);
  assert.match(plain, /<strong>PR #727<\/strong> <code>fix<\/code><\/span>/);
  assert.equal(html.match(/class="markdown-entity-text">label<\/span>/g)?.length, 4);
  assert.doesNotMatch(html, /<a |role="link"/);
  clicks.forEach(click => click());
  assert.deepEqual(calls, ['matter:m500', 'matter:504', 'mail:m', 'session:s', 'wait:w']);
});
