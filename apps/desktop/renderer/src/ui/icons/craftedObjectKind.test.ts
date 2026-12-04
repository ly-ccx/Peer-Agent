import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { createElement, Fragment } from 'react';
import * as React from 'react';
import * as jsx from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { resolveCraftedObjectKind, type CraftedObjectKind } from './craftedObjectKind.ts';

test('object icons resolve document paths, suffixes and delivery types', () => {
  const cases: Record<CraftedObjectKind, string[]> = {
    markdown: ['guide.MD', 'doc.txt', 'report.pdf', 'unknown'],
    diff: ['x.diff', 'x.patch', 'x.ts', 'x.tsx', 'x.rs', 'x.py', 'x.js', 'x.json', 'x.css'],
    pr: ['pr', 'pull_request'], terminal: ['command', 'shell', 'log', 'desktop.log'],
    screenshot: ['x.png', 'x.jpg', 'x.jpeg', 'x.webp', 'x.gif', '/folder/a.JPG?raw=1'],
    canvas: ['page.html', 'view.htm', 'html_canvas'], browser: ['browser'], matter: ['matter', 'matter_dossier'],
  };
  for (const [kind, examples] of Object.entries(cases)) {
    for (const example of examples) assert.equal(resolveCraftedObjectKind(example), kind, example);
  }
  assert.equal(resolveCraftedObjectKind('Release notes.md', 'pull_request'), 'pr');
});

test('all eight layered drawings own their gradient references at compact, card and inspection sizes', () => {
  const exports = {} as typeof import('./CraftedObjectIcon');
  const source = readFileSync(new URL('./CraftedObjectIcon.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  });
  runInNewContext(compiled.outputText, { exports, require: (name: string) => name === 'react' ? React : jsx });
  const kinds = ['markdown', 'diff', 'terminal', 'pr', 'screenshot', 'canvas', 'matter', 'browser'] as const;
  const elements = kinds.flatMap(kind => [16, 18, 32, undefined, 38, 56].map(size => createElement(exports.CraftedObjectIcon, { key: kind + size, kind, size })));
  const svg = renderToStaticMarkup(createElement(Fragment, null, ...elements)).match(/<svg\b[^]*?<\/svg>/g) ?? [];
  assert.equal(svg.length, 48);
  const all = new Set<string>();
  for (const drawing of svg) {
    const ids = [...drawing.matchAll(/<linearGradient id="([^"]+)"/g)].map(match => match[1]);
    assert.ok(ids.length > 0);
    for (const id of ids) { assert.ok(!all.has(id)); all.add(id); assert.ok(drawing.includes(`url(#${id})`)); }
    for (const [, ref] of drawing.matchAll(/url\(#([^)]+)\)/g)) assert.ok(ids.includes(ref));
    assert.match(drawing, /var\(--craft-icon-glint\)/);
  }
});
