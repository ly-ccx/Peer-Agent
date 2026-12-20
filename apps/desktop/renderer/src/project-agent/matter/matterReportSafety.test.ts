import assert from 'node:assert/strict';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsx from 'react/jsx-runtime';
import ts from 'typescript';

const require = createRequire(import.meta.url);
const rendererSrc = resolve(import.meta.dirname, '../..');
const cache = new Map<string, unknown>();
const stubs: Record<string, unknown> = {
  react: React,
  'react/jsx-runtime': jsx,
  'react-dom': { createPortal: (node: unknown) => node },
};

function stub(id: string): unknown | undefined {
  if (id.endsWith('?raw')) return '';
  if (id.includes('/ui/icons') || id.endsWith('/PeerIcon')) return { PeerIcon: () => null };
  if (id.endsWith('/clientApi') || id.endsWith('/clientApi.ts')) return { clientApi: {} };
  if (id.endsWith('/ImageLightbox')) return { ImageLightbox: () => null };
  if (id.endsWith('/WorkbenchContext')) return { useWorkbenchOptional: () => null, useWorkbenchFileActions: () => null, useWorkbenchHost: () => null, useWorkbenchGoalSlot: () => null };
  if (id.endsWith('/localImagePreview')) return { isLocalImagePath: () => false, loadLocalImageDataUrl: async () => '' };
  if (id.endsWith('/RichMediaBlocks')) return { InlineMathView: () => null };
  if (id.endsWith('/streamingTailStabilizer.ts')) return { STREAMING_LINK_PREFIX: '\u0000stream:' };
  return undefined;
}

function resolveModule(fromFile: string, id: string): string | null {
  if (!id.startsWith('.')) return null;
  const base = resolve(dirname(fromFile), id.split('?')[0] ?? id);
  const candidates = [`${base}.ts`, `${base}.tsx`, join(base, 'index.ts'), join(base, 'index.tsx'), base];
  return candidates.find(candidate => existsSync(candidate) && statSync(candidate).isFile()) ?? null;
}

function load(file: string): Record<string, unknown> {
  const cached = cache.get(file);
  if (cached) return cached as Record<string, unknown>;
  const exports: Record<string, unknown> = {};
  cache.set(file, exports);
  const output = ts.transpileModule(readFileSync(file, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    fileName: file,
  }).outputText;
  runInNewContext(output, {
    exports,
    require(id: string) {
      const replaced = stub(id);
      if (replaced) return replaced;
      if (id in stubs) return stubs[id];
      const local = resolveModule(file, id);
      if (local) return load(local);
      return require(id);
    },
    window: { clearTimeout() {}, setTimeout() { return 1; } },
  }, { filename: file });
  return exports;
}

const PAYLOAD = '<script>window.__xss=1</script><img src=x onerror="window.__xss=2"><a href="javascript:window.__xss=3">click</a><button>伪造验收</button>';

test('159-G14 report markdown cannot execute or impersonate native actions', () => {
  const markdown = load(join(rendererSrc, 'workbench/file-preview/MarkdownDocument.tsx'));
  const MarkdownDocument = markdown.MarkdownDocument as (props: {
    content: string; emptyLabel: string; copyLabel: string; copiedLabel: string; isZh: boolean;
  }) => React.ReactElement;
  const view = React.createElement('section', null,
    React.createElement('div', { 'data-matter-report-doc': true },
      React.createElement(MarkdownDocument, {
        content: PAYLOAD, isZh: true, emptyLabel: '文档为空。', copyLabel: '复制', copiedLabel: '已复制',
      })),
    React.createElement('div', { 'data-matter-native-actions': true },
      React.createElement('button', { type: 'button' }, '验收通过'),
      React.createElement('button', { type: 'button' }, '同帖追改')));
  const html = renderToStaticMarkup(view);
  assert.equal((globalThis as { __xss?: unknown }).__xss, undefined);
  const report = html.slice(html.indexOf('data-matter-report-doc'), html.indexOf('data-matter-native-actions'));
  assert.doesNotMatch(report, /<(script|img|a|button)\b/i);
  assert.doesNotMatch(report, /onerror="|href="javascript/);
  assert.match(report, /&lt;script&gt;window\.__xss=1/);
  assert.doesNotMatch(report, /验收通过|同帖追改/);
  assert.match(html, /data-matter-native-actions/);
  const dossier = readFileSync(new URL('./MatterDossier.tsx', import.meta.url), 'utf8');
  const reportAt = dossier.indexOf('data-matter-report-doc');
  const nativeAt = dossier.indexOf('data-matter-native-actions');
  assert.ok(reportAt > 0 && nativeAt > reportAt);
  assert.doesNotMatch(dossier.slice(reportAt, dossier.indexOf('</div>', reportAt)), /验收通过|同帖追改/);
});
