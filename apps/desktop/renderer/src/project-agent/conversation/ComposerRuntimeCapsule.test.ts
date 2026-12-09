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
import { loadManifestCatalog } from '../../../../../../packages/runtime-manifest/src/index.ts';
import { acpCatalogNotice, acpCatalogNoticeCopy, engineState } from '../../settings/runtimeCatalog.ts';
import * as runtimeCatalog from '../../settings/runtimeCatalog.ts';
import { newRuntimeInstance, type RuntimeDirectoryEntry } from '../../settings/runtimeDirectoryState.ts';
import * as runtimeDirectoryState from '../../settings/runtimeDirectoryState.ts';

const capabilities = (models: readonly string[]): RuntimeCapabilities => ({
  supportsDirectChat: true,
  supportsPersistentThread: true,
  supportsMidTurnSteer: false,
  supportsApprovalBridge: 'callback',
  supportsMcpPassthrough: false,
  supportsBrowserNative: false,
  supportsResume: true,
  supportsCancel: true,
  supportsPreDispatchRoundLimit: false,
  supportsProcessTreeContainment: true,
  quotaSource: 'log',
  models: [...models],
  efforts: [],
});

function acpEntry(diagnostic: string | null, admitted: boolean, models: readonly string[] = []): RuntimeDirectoryEntry {
  const manifest = loadManifestCatalog().find(item => item.id === 'antigravity_acp');
  assert.ok(manifest);
  const instance = newRuntimeInstance(manifest);
  const probe: RuntimeInstanceProbeResult = {
    kind: 'acp',
    instanceId: instance.instanceId,
    manifestId: manifest.id,
    transport: 'acp_stdio',
    version: '1.5.2',
    protocol: 'acp_stdio',
    admitted,
    admissionBlockers: [],
    capabilities: capabilities(models),
    admissionCode: diagnostic,
    diagnostic,
    installationPath: null,
    elapsedMs: 3,
  };
  return { manifest, instance, source: 'configured', probe };
}

function loadNote() {
  const exports: { AcpCatalogNote?: (props: {
    entry?: RuntimeDirectoryEntry;
    zh: boolean;
    onProbe: () => void;
    onOpenSettings: () => void;
  }) => ReactNode } = {};
  const compiled = ts.transpileModule(readFileSync(new URL('./AcpCatalogNote.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return react;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id.includes('runtimeCatalog')) return runtimeCatalog;
      if (id.includes('runtimeDirectoryState')) return runtimeDirectoryState;
      if (id.includes('PeerIcon')) return { PeerIcon: () => createElement('span', { 'data-peer-icon': '1' }) };
      throw new Error(`Unexpected import ${id}`);
    },
  });
  assert.equal(typeof exports.AcpCatalogNote, 'function');
  return exports.AcpCatalogNote as NonNullable<typeof exports.AcpCatalogNote>;
}

const AcpCatalogNote = loadNote();

test('an empty ACP catalog explains sign-in, timeout, and an undeclared engine', () => {
  const auth = acpEntry('runtime_acp_auth_required', false);
  const timedOut = acpEntry('runtime_catalog_probe_timeout', false);
  const undeclared = acpEntry(null, true);
  const ready = acpEntry(null, true, ['gemini-4-neon']);
  assert.equal(engineState(auth), 'needsLogin');
  assert.equal(engineState(timedOut), 'timedOut');
  assert.equal(engineState(ready), 'ready');
  assert.equal(acpCatalogNotice(auth), 'auth');
  assert.equal(acpCatalogNotice(timedOut), 'failed');
  assert.equal(acpCatalogNotice(undeclared), 'undeclared');
  assert.equal(acpCatalogNotice(ready), 'none');
  assert.equal(acpCatalogNoticeCopy('auth', true), '该引擎当前未登录，暂无法拉取可用模型');
  assert.equal(acpCatalogNoticeCopy('auth', false), 'Sign in to this engine to load available models.');
  assert.equal(acpCatalogNoticeCopy('failed', true), '未能拉取模型列表（探测超时或出错）');
  assert.equal(acpCatalogNoticeCopy('failed', false), 'Could not load models from this engine.');
  assert.match(acpCatalogNoticeCopy('undeclared', true) ?? '', /未声明可选模型/);

  const authHtml = renderToStaticMarkup(createElement(AcpCatalogNote, { entry: auth, zh: true, onProbe() {}, onOpenSettings() {} }));
  assert.match(authHtml, /该引擎当前未登录，暂无法拉取可用模型/);
  assert.match(authHtml, /重新探测/);
  assert.match(authHtml, /前往设置/);
  assert.match(authHtml, /data-peer-icon/);

  const failedHtml = renderToStaticMarkup(createElement(AcpCatalogNote, { entry: timedOut, zh: false, onProbe() {}, onOpenSettings() {} }));
  assert.match(failedHtml, /Could not load models from this engine\./);
  assert.match(failedHtml, /Probe again/);
  assert.match(failedHtml, /Open settings/);

  const quietHtml = renderToStaticMarkup(createElement(AcpCatalogNote, { entry: undeclared, zh: true, onProbe() {}, onOpenSettings() {} }));
  assert.match(quietHtml, /该引擎未声明可选模型，将使用默认模型/);
  assert.match(quietHtml, /重新探测/);
  assert.doesNotMatch(quietHtml, /前往设置/);
  assert.equal(renderToStaticMarkup(createElement(AcpCatalogNote, { entry: ready, zh: true, onProbe() {}, onOpenSettings() {} })), '');
});
