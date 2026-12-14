import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

function loadComponent(name: string, imports: Record<string, unknown>) {
  const exports: Record<string, React.ComponentType<Record<string, unknown>>> = {};
  runInNewContext(ts.transpileModule(readFileSync(new URL(name, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  return exports;
}

const react = await import('react');
const jsx = await import('react/jsx-runtime');
const { MatterBreadcrumb } = loadComponent('./MatterBreadcrumb.tsx', {
  react, 'react/jsx-runtime': jsx,
  '../../clientApi': { clientApi: {} },
  '../ExecutorIcon': { ExecutorIcon: () => null, executorKindFromRuntime: () => 'peer' },
  '../../ui/icons': { PeerIcon: (props: { name?: string; size?: number }) => createElement('svg', { 'data-icon': props.name, width: props.size }) },
  './MatterPrimitives': { matterRunModel: () => 'Claude Opus 4.6 · 高', matterRunRole: () => '协作助手' },
  './matterState': { matterDisplayTitle: (matter: { number: number; title: string }) => `#${matter.number} ${matter.title}` },
});

const matter = { matterId: 'm1', number: 12, title: '核对发布清单' };
const run = { sessionId: 'run', followUpEpoch: 0, role: 'worker', state: 'settled' };

function render(isZh: boolean, inspectorOpen: boolean) {
  return renderToStaticMarkup(createElement(MatterBreadcrumb, {
    workspaceId: 'desktop', botName: 'Peer', matter, run, isZh, titleId: 'crumb',
    onBot() {}, onMatter() {}, onEvidence() {}, inspectorOpen, inspectorId: 'inspector',
  }));
}

test('the matter run header uses a 32x32 icon-only info toggle labeled 详情 instead of Evidence', () => {
  const open = render(true, true);
  assert.equal(open.includes('>Evidence<'), false);
  assert.match(open, /class="bot-profile is-icon bot-inspector-toggle matter-breadcrumb-details is-active"/);
  assert.match(open, /aria-expanded="true"/);
  assert.match(open, /aria-controls="inspector"/);
  assert.match(open, /aria-label="详情"/);
  assert.match(open, /title="详情"/);
  assert.match(open, /data-icon="info"/);
  assert.match(open, /width="16"/);
  assert.doesNotMatch(open, /data-icon="panelRight"/);
  assert.doesNotMatch(open, /<span>详情<\/span>/);
  assert.ok(open.indexOf('Claude Opus 4.6 · 高') < open.indexOf('matter-breadcrumb-details'));
  const closed = render(false, false);
  assert.equal(closed.includes('>Evidence<'), false);
  assert.match(closed, /class="bot-profile is-icon bot-inspector-toggle matter-breadcrumb-details"/);
  assert.match(closed, /aria-expanded="false"/);
  assert.match(closed, /aria-label="Details"/);
  assert.match(closed, /title="Details"/);
  assert.match(closed, /data-icon="info"/);
  assert.doesNotMatch(closed, /<span>Details<\/span>/);
  assert.doesNotMatch(closed, /is-active/);
  const source = readFileSync(new URL('./MatterBreadcrumb.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(source, />Evidence</);
  const shell = readFileSync(new URL('../BotListShell.tsx', import.meta.url), 'utf8');
  assert.match(shell, /onEvidence=\{currentRun && !historicalRun \? toggleInspector : undefined\}/);
  assert.match(shell, /inspectorOpen=\{inspectorOpen\}/);
  const css = readFileSync(new URL('../styles/bot-matter.css', import.meta.url), 'utf8');
  assert.match(css, /\.bot-main-head\.is-matter \.matter-breadcrumb-details \{[^}]*margin-inline-start:\s*var\(--space-2\);[^}]*border-color:\s*transparent;/);
});
