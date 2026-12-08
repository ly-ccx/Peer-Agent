import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement, type ReactNode } from 'react';
import * as react from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import type { RuntimeCapabilities, RuntimeInstanceProbeResult } from '@peer-agent/protocol';
import { loadManifestCatalog } from '../../../../../packages/runtime-manifest/src/index.ts';
import * as runtimeCatalog from './runtimeCatalog.ts';
import { newRuntimeInstance, type RuntimeDirectoryEntry } from './runtimeDirectoryState.ts';
import * as runtimeDirectoryState from './runtimeDirectoryState.ts';

function loadDetail() {
  const exports: { formatReasoningEfforts?: (efforts: readonly string[], zh: boolean) => string; RuntimeEngineDetail?: (props: {
    entry: RuntimeDirectoryEntry; zh: boolean; isDefault: boolean; checking: boolean;
    actions: null; globalDefault: string; modelCount: number;
  }) => ReactNode } = {};
  const compiled = ts.transpileModule(readFileSync(new URL('./RuntimeEngineDetail.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return react;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id.startsWith('./runtimeCatalog')) return runtimeCatalog;
      if (id.startsWith('./runtimeDirectoryState')) return runtimeDirectoryState;
      throw new Error(`Unexpected import ${id}`);
    },
  });
  assert.equal(typeof exports.formatReasoningEfforts, 'function');
  assert.equal(typeof exports.RuntimeEngineDetail, 'function');
  return exports as Required<typeof exports>;
}

const { formatReasoningEfforts, RuntimeEngineDetail } = loadDetail();

test('reasoning efforts stay in fixed order and use short Chinese labels', () => {
  const scrambled = ['high', 'low', 'medium', 'xhigh', 'max', 'minimal'];
  assert.equal(formatReasoningEfforts(scrambled, true), '极简 · 低 · 中 · 高 · 超高 · 最大');
  assert.equal(formatReasoningEfforts(scrambled, false), 'minimal · low · medium · high · xhigh · max');
  assert.equal(formatReasoningEfforts(['xhigh', 'HIGH', 'low'], true), '低 · 高 · 超高');
  assert.equal(formatReasoningEfforts(['custom', 'high', 'low'], false), 'low · high · custom');
  assert.equal(formatReasoningEfforts(['high', 'low', 'medium', 'xhigh'], true), '低 · 中 · 高 · 超高');
});

test('runtime detail shows ordered Chinese reasoning efforts', () => {
  const manifest = loadManifestCatalog().find(item => item.id === 'codex');
  assert.ok(manifest);
  const instance = newRuntimeInstance(manifest);
  const capabilities: RuntimeCapabilities = {
    supportsDirectChat: true,
    supportsPersistentThread: true,
    supportsMidTurnSteer: false,
    supportsApprovalBridge: 'callback',
    supportsMcpPassthrough: false,
    supportsBrowserNative: false,
    supportsResume: true,
    supportsCancel: true,
    supportsPreDispatchRoundLimit: false,
    supportsProcessTreeContainment: false,
    quotaSource: 'subscription',
    models: ['gpt-5.4'],
    efforts: ['high', 'low', 'medium', 'xhigh'],
  };
  const probe: RuntimeInstanceProbeResult = {
    kind: 'codex',
    instanceId: instance.instanceId,
    manifestId: manifest.id,
    transport: manifest.transport,
    version: '0.174.0',
    protocol: 'codex_app_server',
    admitted: true,
    admissionBlockers: [],
    capabilities,
    admissionCode: null,
    diagnostic: null,
    installationPath: '/usr/local/bin/codex',
    elapsedMs: 12,
  };
  const entry: RuntimeDirectoryEntry = { manifest, instance, source: 'configured', probe };
  const html = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
    entry, zh: true, isDefault: true, checking: false, modelCount: 2, actions: null, globalDefault: '设为默认',
  }));
  assert.match(html, /推理强度/);
  assert.match(html, /低 · 中 · 高 · 超高/);
  assert.doesNotMatch(html, /high · low · medium · xhigh/);
});

test('runtime engine stylesheet drops the stacked rules', () => {
  const css = readFileSync(new URL('./runtime-engines.css', import.meta.url), 'utf8');
  assert.equal(css.includes('border-bottom'), false);
  assert.equal(css.includes('border-block'), false);
  assert.match(css, /\.runtime-detail dl \{[^}]*display: grid;[^}]*gap: 14px;[^}]*margin: 16px 0 0;/s);
  assert.match(css, /grid-template-columns: 7\.5rem minmax\(0, 1fr\)/);
  assert.match(css, /\.runtime-grid \{[^}]*gap: 28px;[^}]*padding-top: 4px;[^}]*border: 0;/s);
  assert.match(css, /\.runtime-detail-tabs \{[^}]*background: var\(--control-fill\);/s);
  assert.match(css, /button\[aria-selected="true"\] \{[^}]*background: var\(--paper-raised\);/s);
  assert.match(css, /\.llm-runtime-card\[aria-pressed="true"\] \{ background: var\(--paper-raised\); box-shadow: none; \}/);
  assert.doesNotMatch(css, /\.runtime-catalog-list li \{[^}]*border-block/s);
});
