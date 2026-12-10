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

test('UnifiedRuntimeModelCapsule renders without lock/handoff chrome and switches engines directly on click', () => {
  const commits: unknown[] = [];
  let portalTree: ReactNode = null;
  const exports: { UnifiedRuntimeModelCapsule?: (props: Record<string, unknown>) => ReactNode } = {};
  const compiled = ts.transpileModule(readFileSync(new URL('./UnifiedRuntimeModelCapsule.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  let openStateIntercepted = false;
  const reactWithOpen = {
    ...react,
    useState<T>(initial: T | (() => T)) {
      if (!openStateIntercepted && initial === false) {
        openStateIntercepted = true;
        return react.useState(true as unknown as T);
      }
      return react.useState(initial);
    },
  };
  runInNewContext(compiled, {
    exports,
    document: { body: {} },
    require(id: string) {
      if (id === 'react') return reactWithOpen;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react-dom') return { createPortal: (node: ReactNode) => { portalTree = node; return node; } };
      if (id.endsWith('.css')) return {};
      if (id.includes('compositionGuard')) return { isImeKey: () => false };
      if (id.includes('preferences')) return { effortLabel: (v: string) => v, effortShortLabel: (v: string) => v };
      if (id.includes('useInteractionLayer')) return { useInteractionLayer: () => {} };
      if (id.includes('ExecutorIcon')) return { ExecutorIcon: () => createElement('span', { 'data-executor-icon': '1' }) };
      if (id.includes('PeerIcon')) return { PeerIcon: ({ name }: { name: string }) => createElement('span', { 'data-peer-icon': name }) };
      if (id.includes('ModelParameters')) return { RequestChannelToggle: () => null };
      if (id.includes('effortSlider')) {
        return {
          effortIndexForLevel: () => 0,
          effortIndexFromValue: () => 0,
          effortLevelForDisplay: (e: string) => e,
          snapEffortValue: (v: number) => v,
        };
      }
      if (id.includes('unifiedRuntimeCapsuleModel')) {
        return {
          filterDirectory: (engines: unknown[]) => ({ recent: [], rest: engines }),
          readRecentEngines: () => [],
          rememberEngine: (r: string[], id: string) => [id, ...r],
          resolveEnginePick: (cur: string | undefined, target: string) => (cur === target ? { type: 'same' } : { type: 'select' }),
          searchEngines: () => ({ pairs: [], engines: [] }),
          segmentThumbStyle: () => ({ transform: 'translateX(0px)', width: '0px', opacity: '0' }),
          triggerLabel: (e: string, m: string, ext: boolean) => (ext ? e : m),
          triggerTitle: (e: string, m: string) => `${e} · ${m}`,
          writeRecentEngines: () => {},
        };
      }
      throw new Error(`Unexpected import ${id}`);
    },
  });
  const Capsule = exports.UnifiedRuntimeModelCapsule;
  assert.equal(typeof Capsule, 'function');
  const engines = [
    {
      id: 'antigravity-acp-default', manifestId: 'antigravity_acp', name: 'Google Antigravity',
      subtitle: 'ACP · stdio · v1.5.27', kind: 'antigravity-acp', ready: true, selectable: true, modelCount: 2,
      models: [{ id: ':runtime-default', label: '引擎默认模型', defaultModel: true }, { id: 'gemini-4-neon', label: 'Gemini 4 Neon' }],
      searchText: 'antigravity',
    },
    {
      id: 'codex-default', manifestId: 'codex', name: 'Codex CLI',
      subtitle: 'App Server · v0.1.0', kind: 'codex', ready: true, selectable: true, modelCount: 1,
      models: [{ id: ':runtime-default', label: '引擎默认模型', defaultModel: true }],
      searchText: 'codex',
    },
  ];
  const html = renderToStaticMarkup(createElement(Capsule as any, {
    engines,
    currentEngineId: 'antigravity-acp-default',
    modelGroups: [{ id: 'runtime', label: 'Google Antigravity', models: engines[0].models }],
    selectedModelId: 'gemini-4-neon',
    modelLabel: 'Gemini 4 Neon',
    externalDefault: false,
    engineName: 'Google Antigravity',
    kind: 'antigravity-acp',
    effort: 'high',
    effortLevels: ['default', 'low', 'medium', 'high', 'xhigh'],
    onEffortChange() {},
    selectionEnabled: true,
    zh: true,
    onCommit: (next: unknown) => { commits.push(next); },
  }));
  assert.doesNotMatch(html, /data-peer-icon="lock"/);
  assert.doesNotMatch(html, /本对话已绑定|交接上下文到其他引擎|使用其他引擎新开空白对话|需要新开对话|unified-runtime-card/);
  assert.match(html, /class="unified-runtime-head"[\s\S]*class="unified-runtime-search"/);
  assert.match(html, /ACP · stdio · v1\.5\.27/);

  // Inspect rendered engine button handler in the portal tree and confirm clicking Codex calls onCommit directly.
  const textOf = (node: unknown): string => {
    if (typeof node === 'string' || typeof node === 'number') return String(node);
    if (Array.isArray(node)) return node.map(textOf).join('');
    if (node && typeof node === 'object' && 'props' in node) {
      return textOf((node as { props?: { children?: unknown } }).props?.children);
    }
    return '';
  };
  const findButton = (node: unknown, label: string): { props: { onClick?: () => void } } | null => {
    if (!node || typeof node !== 'object') return null;
    if (Array.isArray(node)) {
      for (const child of node) {
        const hit = findButton(child, label);
        if (hit) return hit;
      }
      return null;
    }
    const el = node as { type?: unknown; props?: { children?: unknown; onClick?: () => void } };
    if (el.type === 'button' && textOf(el.props?.children).includes(label)) {
      return el as { props: { onClick?: () => void } };
    }
    return findButton(el.props?.children, label);
  };
  const codexBtn = findButton(portalTree, 'Codex CLI');
  assert.ok(codexBtn, 'expected Codex CLI button in engines pane');
  codexBtn.props.onClick?.();
  assert.equal(commits.length, 1);
  assert.deepEqual({ ...(commits[0] as Record<string, unknown>) }, { type: 'engine', engineId: 'codex-default', modelId: undefined });
});
