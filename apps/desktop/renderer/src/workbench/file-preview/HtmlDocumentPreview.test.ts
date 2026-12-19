import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as React from 'react';
import * as jsx from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import {
  CANVAS_BYTE_LIMIT,
  FORBIDDEN_SANDBOX_TOKENS,
  INLINE_CANVAS_CSP,
  INLINE_CANVAS_SANDBOX,
} from '../../chat/components/markdown/richMediaPolicy.ts';
import * as policy from '../../chat/components/markdown/richMediaPolicy.ts';
import * as fileTypes from './fileTypes.ts';

function load() {
  const exports: Record<string, unknown> = {};
  const code = ts.transpileModule(readFileSync(new URL('./HtmlDocumentPreview.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const modules: Record<string, unknown> = {
    react: React,
    'react/jsx-runtime': jsx,
    '../../chat/components/markdown/richMediaPolicy': policy,
    './fileTypes': fileTypes,
    './SourceViewer': { SourceViewer: (props: { content: string }) => jsx.jsx('div', { 'data-source-viewer': 'true', 'data-bytes': props.content.length }) },
    './html-document-preview.css': {},
  };
  runInNewContext(code, {
    exports,
    require(id: string) { if (id in modules) return modules[id]; throw Error(id); },
    crypto,
  });
  return exports as { HtmlDocumentPreview: (props: { content: string; path: string; isZh?: boolean }) => React.ReactElement };
}

function markup(content: string, isZh = true) {
  const { HtmlDocumentPreview } = load();
  return renderToStaticMarkup(jsx.jsx(HtmlDocumentPreview, { content, path: '/fixture/demo.html', isZh }));
}

const hosted = `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src *"><base href="https://evil.example/"><style id="demo">h1{color:tomato}</style></head><body><h1>设置界面</h1></body></html>`;

test('sandboxed HTML preview keeps the zero-privilege canvas policy', () => {
  const source = readFileSync(new URL('./HtmlDocumentPreview.tsx', import.meta.url), 'utf8');
  for (const token of FORBIDDEN_SANDBOX_TOKENS) assert.equal(source.includes(token), false, token);
  assert.equal(INLINE_CANVAS_SANDBOX, 'allow-scripts');
  const html = markup(hosted);
  const srcdoc = html.match(/srcDoc="([^"]*)"/)?.[1]
    ?.replaceAll('&quot;', '"').replaceAll('&#x27;', "'").replaceAll('&#39;', "'")
    .replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&');
  assert.ok(srcdoc);
  assert.match(html, /sandbox="allow-scripts"/);
  assert.match(html, /referrerPolicy="no-referrer"|referrerpolicy="no-referrer"/);
  assert.match(html, /data-peer-html-preview="sandbox"/);
  for (const token of FORBIDDEN_SANDBOX_TOKENS) {
    assert.equal(html.includes(token), false, token);
    assert.equal(srcdoc.includes(token), false, token);
  }
  assert.ok(srcdoc.includes(INLINE_CANVAS_CSP));
  assert.equal(srcdoc.includes('evil.example'), false);
  assert.equal(srcdoc.includes('<base'), false);
  assert.equal(srcdoc.includes('default-src *'), false);
  const themeAt = srcdoc.indexOf('data-peer-theme');
  const ownStyleAt = srcdoc.indexOf('id="demo"');
  assert.ok(themeAt >= 0 && ownStyleAt > themeAt, 'document styles stay after the injected theme sheet');
  assert.match(html, /<iframe/);
});

test('empty HTML and files over the canvas byte limit do not enter the sandbox', () => {
  assert.match(markup('  \n'), /文件为空。/);
  assert.doesNotMatch(markup('  \n'), /<iframe/);
  assert.match(markup('  \n', false), /The file is empty\./);
  const over = markup(`${'x'.repeat(CANVAS_BYTE_LIMIT + 1)}`);
  assert.match(over, /超过 512 KB 沙箱预览上限/);
  assert.match(over, /data-source-viewer="true"/);
  assert.doesNotMatch(over, /<iframe/);
  assert.match(markup('x'.repeat(CANVAS_BYTE_LIMIT + 1), false), /512 KB sandbox preview limit/);
});
