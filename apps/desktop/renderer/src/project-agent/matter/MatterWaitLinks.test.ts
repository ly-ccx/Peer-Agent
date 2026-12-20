import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

const jsx = await import('react/jsx-runtime');
const react = await import('react');
function load(path: string, dependencies: Record<string, unknown>) {
  const exports: Record<string, React.ComponentType<Record<string, unknown>>> = {};
  const source = readFileSync(new URL(path, import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { return dependencies[id] ?? { 'react/jsx-runtime': jsx, react }[id]; } });
  return exports;
}
const icons = load('../../ui/icons/PeerIcon.tsx', { './LUCIDE-LICENSE?raw': { default: 'license' } });
const { MatterWaitLinks } = load('./MatterWaitLinks.tsx', { '../../ui/icons': icons, '../../clientApi': {} });
function render(links: unknown[], isZh = true) {
  return renderToStaticMarkup(createElement(MatterWaitLinks, { links, isZh }));
}

test('empty projection, terminal history, SVG sizes and safe targets', () => {
  assert.equal(render([]), '');
  const row = { waitId: '1', label: '等待 PR #694 更新', state: 'fired', version: 2 };
  for (const [kind, url] of [['pr', 'https://github.com/demo/core/pull/694'], ['workflow_run', 'https://github.com/demo/core/actions/runs/12']]) {
    const html = render([{ ...row, kind, url }]);
    assert.match(html, /<button /);
    assert.match(html, /已触发/);
    assert.match(html, /width="14"/);
    assert.match(html, /width="12"/);
  }
  for (const kind of ['timer_once', 'webhook', 'process_exit']) {
    const html = render([{ ...row, kind, url: 'https://github.com/demo/core/pull/694', state: 'armed', deadlineAt: '2030-01-01T00:00:00Z' }]);
    assert.doesNotMatch(html, /github|<button|width="12"/);
    assert.match(html, /截止 \d\d:\d\d/);
  }
  for (const url of ['http://github.com/a/b/pull/1', 'https://token@github.com/a/b/pull/1', 'https://github.com/a/b/pull/1?secret=bad', 'javascript:alert(1)']) {
    assert.doesNotMatch(render([{ ...row, kind: 'pr', url }]), /<button|secret|token@|javascript/);
  }
  assert.match(render([{ ...row, kind: 'timer_once', state: 'expired' }], false), /Expired/);
});
