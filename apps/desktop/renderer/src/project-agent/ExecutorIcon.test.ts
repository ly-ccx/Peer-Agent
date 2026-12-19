import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import * as react from 'react';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';

const catalog = await import('./runtimeBrandCatalog.ts');

function loadExecutor() {
  const exports: Partial<typeof import('./ExecutorIcon')> = {};
  const compiled = ts.transpileModule(readFileSync(new URL('./ExecutorIcon.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react') return react;
      if (id === './runtimeBrandCatalog') return catalog;
      if (id === './styles/runtime-brand-icon.css') return {};
      throw new Error(`Unexpected import ${id}`);
    },
  });
  assert.ok(exports.ExecutorIcon);
  return exports.ExecutorIcon;
}

const ExecutorIcon = await loadExecutor();

function paint(props: { kind?: string; manifestId?: string | null; brandTone?: 'brand' | 'mono'; title?: string }) {
  return renderToStaticMarkup(createElement(ExecutorIcon, props));
}

test('mainstream engines paint the official registry SVG and drop the drawn stand-ins', () => {
  const cases = [
    { props: { kind: 'codex' }, brand: 'codex-acp', snippet: 'M22.282 9.821' },
    { props: { kind: 'claude-code' }, brand: 'claude-acp', snippet: 'M 233.959793' },
    { props: { kind: 'claude_code', manifestId: 'claude_code' }, brand: 'claude-acp', snippet: 'M 233.959793' },
    { props: { manifestId: 'cursor_agent' }, brand: 'cursor', snippet: 'viewBox="0 0 466.73 532.09"' },
    { props: { kind: 'opencode' }, brand: 'opencode', snippet: 'M13 14H3V2H13V14Z' },
    { props: { kind: 'gemini-cli' }, brand: 'gemini', snippet: 'M11.04 19.32' },
    { props: { manifestId: 'github-copilot-cli' }, brand: 'github-copilot-cli', snippet: 'currentColor' },
    { props: { manifestId: 'grok-build' }, brand: 'grok-build', snippet: 'currentColor' },
    { props: { manifestId: 'kimi-code' }, brand: 'kimi-code', snippet: 'currentColor' },
    { props: { manifestId: 'qwen-code' }, brand: 'qwen-code', snippet: 'currentColor' },
  ];
  for (const item of cases) {
    const markup = paint(item.props);
    assert.match(markup, new RegExp(`data-runtime-brand="${item.brand}"`), item.brand);
    assert.match(markup, /class="runtime-brand-icon"/);
    assert.match(markup, new RegExp(item.snippet));
    assert.equal(markup.includes('<mask'), false, item.brand);
    for (const fake of ['M8 2v12M2 8h12', 'M8 5a3 3 0 1 0-3 5h3', 'm4 5 3 3-3 3m4 0h4']) {
      assert.equal(markup.includes(fake), false, fake);
    }
  }
  const cube = paint({ kind: 'acp', manifestId: 'custom_acp' });
  assert.match(cube, /data-runtime-brand="cube"/);
  assert.match(cube, /m8 2 5 3v6l-5 3-5-3V5Zm-5 3/);
  assert.equal(cube.includes('runtime-brand-icon'), false);
  const peer = paint({ kind: 'peer', title: 'Peer 小猫 CLI' });
  assert.match(peer, /data-runtime-brand="peer"/);
  assert.match(peer, /<mask id="/);
  assert.match(peer, /aria-label="Peer 小猫 CLI"/);
  const colored = paint({ kind: 'claude-code' });
  assert.match(colored, /--runtime-brand-paper:#D97757/);
  assert.match(colored, /--runtime-brand-obsidian:#E68A6B/);
  const mono = paint({ kind: 'claude-code', brandTone: 'mono' });
  assert.match(mono, /--runtime-brand-paper:#18191B/);
  assert.match(mono, /data-brand-tone="mono"/);
  const ink = paint({ kind: 'codex' });
  assert.match(ink, /--runtime-brand-paper:#18191B/);
  assert.match(ink, /--runtime-brand-obsidian:#ECEEF2/);
});
