import { extendedEffortLabels } from '@peer-agent/i18n';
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
import { acpBoundaryNote, acpCatalogNotice, engineDetails, engineState, engineStatus } from './runtimeCatalog.ts';
import * as runtimeCatalog from './runtimeCatalog.ts';
import { newRuntimeInstance, type RuntimeDirectoryEntry } from './runtimeDirectoryState.ts';
import * as runtimeDirectoryState from './runtimeDirectoryState.ts';

function loadDetail() {
  const exports: {
    formatReasoningEfforts?: (efforts: readonly string[], zh: boolean) => string;
    runtimeCliMissing?: (entry: RuntimeDirectoryEntry) => boolean;
    runtimeOffersManagedInstall?: (entry: RuntimeDirectoryEntry) => boolean;
    RuntimeDetailMenu?: (props: { zh: boolean; items: readonly { key: string; label: string; danger?: boolean; separatorBefore?: boolean; onSelect: () => void }[]; defaultOpen?: boolean }) => ReactNode;
    RuntimeEngineDetail?: (props: {
      entry: RuntimeDirectoryEntry; zh: boolean; isDefault: boolean; checking: boolean;
      actions: ReactNode; globalDefault: ReactNode; modelCount: number;
      onOpenProviders?: () => void; onChoosePath?: () => void; onProbe?: () => void;
    }) => ReactNode;
  } = {};
  const compiled = ts.transpileModule(readFileSync(new URL('./RuntimeEngineDetail.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === '@peer-agent/i18n') return { extendedEffortLabels };
      if (id === 'react') return react;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id.startsWith('./runtimeCatalog')) return runtimeCatalog;
      if (id.startsWith('./runtimeDirectoryState')) return runtimeDirectoryState;
      if (id.includes('ExecutorIcon')) return {
        ExecutorIcon: (props: { manifestId?: string }) => createElement('span', { 'data-executor-icon': props.manifestId ?? '' }),
        executorKindFromRuntime: () => 'acp',
      };
      if (id.includes('/ui/icons')) return { PeerIcon: () => createElement('span', { 'data-peer-icon': '1' }) };
      if (id.includes('useInteractionLayer')) return { useInteractionLayer() { return undefined; } };
      throw new Error(`Unexpected import ${id}`);
    },
  });
  assert.equal(typeof exports.formatReasoningEfforts, 'function');
  assert.equal(typeof exports.RuntimeEngineDetail, 'function');
  assert.equal(typeof exports.RuntimeDetailMenu, 'function');
  return exports as Required<typeof exports>;
}

const { formatReasoningEfforts, RuntimeEngineDetail, RuntimeDetailMenu, runtimeCliMissing, runtimeOffersManagedInstall } = loadDetail();

test('reasoning efforts stay in fixed order and use short Chinese labels', () => {
  const scrambled = ['high', 'low', 'medium', 'xhigh', 'max', 'minimal'];
  assert.equal(formatReasoningEfforts(scrambled, true), '极低 · 低 · 中 · 高 · 超高 · 最大');
  assert.equal(formatReasoningEfforts(scrambled, false), 'Minimal · Low · Medium · High · Extra high · Max');
  assert.equal(formatReasoningEfforts(['xhigh', 'HIGH', 'low'], true), '低 · 高 · 超高');
  assert.equal(formatReasoningEfforts(['custom', 'high', 'low'], false), 'Low · High · custom');
  assert.equal(formatReasoningEfforts(['high', 'low', 'medium', 'xhigh'], true), '低 · 中 · 高 · 超高');
  assert.equal(formatReasoningEfforts(['high', 'default', 'low', 'off', 'none'], false), 'Off · None · Low · Default · High');
  assert.equal(formatReasoningEfforts(['ultra', 'off', 'minimal'], true), '关闭 · 极低 · 极高');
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

test('runtime engine stylesheet fills the sheet and quiets the detail', () => {
  const css = readFileSync(new URL('./runtime-engines.css', import.meta.url), 'utf8');
  assert.equal(css.includes('border-bottom'), false);
  assert.equal(css.includes('border-block'), false);
  assert.equal(css.includes('max-width: 66rem'), false);
  assert.equal(css.includes('border: 1px solid var(--chrome-hairline)'), false);
  assert.match(css, /max-width:\s*none/);
  assert.match(css, /grid-template-columns:\s*276px minmax\(0, 1fr\)/);
  assert.match(css, /white-space:\s*nowrap/);
  assert.match(css, /\.runtime-stat-grid \{[^}]*repeat\(auto-fit, minmax\(175px, 1fr\)\)/s);
  assert.match(css, /\.runtime-detail-row :is\(dd, ul\) \{[^}]*flex:\s*1 1 0/s);
  assert.match(css, /overflow-wrap:\s*anywhere/);
  assert.match(css, /\.runtime-detail-actions \{[^}]*flex:\s*0 0 auto/s);
  assert.match(css, /\.runtime-grid \{[^}]*gap: 28px;[^}]*border: 0;/s);
  assert.match(css, /\.runtime-detail-tabs \{[^}]*background: var\(--control-fill\);/s);
  assert.match(css, /button\[aria-selected="true"\] \{[^}]*background: var\(--paper-raised\);/s);
  assert.match(css, /\.llm-runtime-card\[aria-pressed="true"\] \{ background: var\(--paper-raised\); box-shadow: none; \}/);
  assert.match(css, /\.runtime-editor-form :is\(input, select, textarea\) \{[^}]*border:\s*0;/s);
  assert.doesNotMatch(css, /\.runtime-catalog-list li \{[^}]*border-block/s);
});

test('overview uses a full-width summary and keeps probed facts', () => {
  const manifest = loadManifestCatalog().find(item => item.id === 'peer');
  assert.ok(manifest);
  const entry: RuntimeDirectoryEntry = { manifest, instance: newRuntimeInstance(manifest), source: 'configured' };
  const html = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
    entry, zh: true, isDefault: true, checking: false, modelCount: 13, actions: null, globalDefault: '设为新对话默认',
    onOpenProviders() {},
  }));
  assert.match(html, /runtime-stat-grid/);
  assert.match(html, /当前全局默认/);
  assert.match(html, /Peer Core · 订阅与账本/);
  assert.match(html, /已连接 13 个模型/);
  assert.match(html, /查看模型提供商/);
  assert.match(html, /零外部 CLI 依赖/);
  assert.equal((html.match(/runtime-detail-actions/g) ?? []).length, 1);
});

test('a missing managed CLI offers one install button in the header and only path selection in the banner', () => {
  const base = loadManifestCatalog().find(item => item.id === 'codex');
  assert.ok(base);
  const manifest = { ...base, managedInstall: { supported: true, kind: 'npm' as const } };
  const entry: RuntimeDirectoryEntry = { manifest, instance: newRuntimeInstance(manifest), source: 'catalog' };
  assert.equal(runtimeCliMissing(entry), true);
  assert.equal(runtimeOffersManagedInstall(entry), true);
  const html = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
    entry, zh: true, isDefault: false, checking: false, modelCount: 0, globalDefault: '设为新对话默认',
    actions: createElement('button', { type: 'button', className: 'runtime-detail-primary' }, '一键安装'),
    onChoosePath() {},
  }));
  const installButton = /<button\b[^>]*>一键安装<\/button>/g;
  const header = html.match(/<header class="runtime-detail-header">(.*?)<\/header>/s)?.[1];
  const banner = html.match(/<div class="runtime-detail-banner">(.*?)<\/div><\/div>/s)?.[1];
  assert.ok(header);
  assert.ok(banner);
  assert.equal([...html.matchAll(installButton)].length, 1);
  assert.equal([...header.matchAll(installButton)].length, 1);
  assert.deepEqual([...banner.matchAll(/<button\b[^>]*>(.*?)<\/button>/g)].map(match => match[1]), ['指定路径']);
  assert.match(banner, /未在本机可执行路径检测到 CLI，可点击右上角「一键安装」部署到 Peer 受管目录，或手动指定本机路径。/);
  assert.match(html, /设为新对话默认/);
});

test('a missing manual CLI points to re-checking after installation in both locales', () => {
  const manifest = loadManifestCatalog().find(item => item.id === 'custom_acp');
  assert.ok(manifest);
  const entry: RuntimeDirectoryEntry = { manifest, instance: newRuntimeInstance(manifest), source: 'configured' };
  assert.equal(runtimeCliMissing(entry), true);
  assert.equal(runtimeOffersManagedInstall(entry), false);
  for (const [zh, copy] of [
    [true, '未在本机可执行路径检测到 CLI，安装后点击「重新检测」，或手动指定本机路径。'],
    [false, 'No CLI was found on the local executable path. Install it and click Re-check, or choose a local path.'],
  ] as const) {
    const html = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
      entry, zh, isDefault: false, checking: false, modelCount: 0, globalDefault: null, actions: null,
      onChoosePath() {},
    }));
    assert.ok(html.includes(copy));
  }
});

test('secondary engine actions stay in the overflow menu and remain buttons', () => {
  const html = renderToStaticMarkup(createElement(RuntimeDetailMenu, {
    zh: true, defaultOpen: true, items: [
      { key: 'probe', label: '重新检测', onSelect() {} },
      { key: 'edit', label: '编辑配置', onSelect() {} },
      { key: 'clone', label: '克隆账号', onSelect() {} },
      { key: 'delete', label: '删除实例', danger: true, separatorBefore: true, onSelect() {} },
    ],
  }));
  assert.match(html, /aria-label="更多操作"/);
  assert.match(html, /role="menu"/);
  assert.match(html, /role="separator"/);
  assert.match(html, /重新检测/);
  assert.match(html, /编辑配置/);
  assert.match(html, /克隆账号/);
  assert.match(html, /删除实例/);
  assert.match(html, /is-danger/);
  assert.equal((html.match(/role="menuitem"/g) ?? []).length, 4);
});

test('a ready ACP engine shows a quiet permission boundary and an old build asks for an upgrade', () => {
  const catalog = loadManifestCatalog();
  const antigravity = catalog.find(item => item.id === 'antigravity_acp');
  const opencode = catalog.find(item => item.id === 'opencode');
  assert.ok(antigravity);
  assert.ok(opencode);
  assert.equal(antigravity.acpPolicy, undefined);
  assert.equal(opencode.acpPolicy?.verifiedVersion, '2.4.5');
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
    supportsProcessTreeContainment: true,
    quotaSource: 'log',
    models: ['gemini-3-pro', 'gemini-3-flash'],
    efforts: [],
  };
  const ready = (manifest: NonNullable<typeof antigravity>, version: string, installationPath: string): RuntimeDirectoryEntry => {
    const instance = newRuntimeInstance(manifest);
    return {
      manifest, instance, source: 'configured',
      probe: {
        kind: 'acp', instanceId: instance.instanceId, manifestId: manifest.id, transport: 'acp_stdio',
        version, protocol: 'acp_stdio', admitted: true, admissionBlockers: [], capabilities,
        admissionCode: null, diagnostic: null, installationPath,
      },
    };
  };
  const generic = ready(antigravity, '1.5.2', '/managed/antigravity_acp/1.5.2/agy_acp_server.par');
  const locked = ready(opencode, '2.4.6', '/usr/local/bin/opencode');
  assert.equal(engineStatus(generic, true), '就绪 · v1.5.2');
  assert.equal(engineStatus(locked, true), '就绪 · v2.4.6');
  assert.match(acpBoundaryNote(generic, true) ?? '', /已接入标准 ACP 权限回调/);
  assert.match(acpBoundaryNote(generic, false) ?? '', /standard ACP permission callbacks/);
  assert.match(acpBoundaryNote(locked, true) ?? '', /v2\.4\.5 及以上已验证/);
  assert.match(acpBoundaryNote(locked, false) ?? '', /verified for v2\.4\.5\+/);
  const genericHtml = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
    entry: generic, zh: true, isDefault: false, checking: false, modelCount: 0,
    actions: createElement('button', { type: 'button', className: 'runtime-detail-probe' }, '重新检测'),
    globalDefault: createElement('button', { type: 'button' }, '设为新对话默认'),
  }));
  assert.match(genericHtml, /runtime-boundary-note/);
  assert.match(genericHtml, /已接入标准 ACP 权限回调；引擎进程内未触发回调的自主操作遵循其自身安全策略。/);
  assert.match(genericHtml, /agy_acp_server\.par/);
  assert.match(genericHtml, /已探测 2 个模型/);
  assert.doesNotMatch(genericHtml, /runtime-detail-banner[\s\S]*runtime-boundary-note/);
  const stale: RuntimeDirectoryEntry = {
    ...locked,
    probe: { ...locked.probe!, admitted: false, admissionCode: 'runtime_version_unsupported', diagnostic: 'runtime_version_unsupported' },
  };
  assert.match(engineStatus(stale, true), /^仅探测/);
  assert.match(engineDetails(stale, true) ?? '', /请升级后再使用/);
  assert.match(engineDetails(stale, false) ?? '', /Upgrade it before use/);
  assert.equal(acpBoundaryNote(stale, true), undefined);
});

test('an ACP engine that needs sign-in says so and offers a local path', () => {
  const manifest = loadManifestCatalog().find(item => item.id === 'antigravity_acp');
  assert.ok(manifest);
  const instance = newRuntimeInstance(manifest);
  const entry: RuntimeDirectoryEntry = {
    manifest, instance, source: 'configured',
    probe: {
      kind: 'acp', instanceId: instance.instanceId, manifestId: manifest.id, transport: 'acp_stdio',
      version: '1.5.2', protocol: 'acp_stdio', admitted: false, admissionBlockers: [],
      capabilities: {
        supportsDirectChat: true, supportsPersistentThread: true, supportsMidTurnSteer: false,
        supportsApprovalBridge: 'callback', supportsMcpPassthrough: false, supportsBrowserNative: false,
        supportsResume: true, supportsCancel: true, supportsPreDispatchRoundLimit: false,
        supportsProcessTreeContainment: true, quotaSource: 'log', models: [], efforts: [],
      },
      admissionCode: 'runtime_acp_auth_required', diagnostic: 'runtime_acp_auth_required', installationPath: null, elapsedMs: 4,
    },
  };
  assert.equal(engineState(entry), 'needsLogin');
  assert.match(engineStatus(entry, true), /待登录/);
  assert.match(engineStatus(entry, false), /Sign-in required/);
  const html = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
    entry, zh: true, isDefault: false, checking: false, modelCount: 0, actions: null, globalDefault: '设为默认',
    onChoosePath() {}, onProbe() {},
  }));
  assert.match(html, /待登录/);
  assert.match(html, /该引擎当前未登录，暂无法拉取可用模型/);
  assert.match(html, /重新探测/);
  assert.match(html, /改用本机路径/);
});

test('a failed ACP catalog probe shows the retry banner and a local path', () => {
  const manifest = loadManifestCatalog().find(item => item.id === 'antigravity_acp');
  assert.ok(manifest);
  const instance = newRuntimeInstance(manifest);
  const probe = (diagnostic: string): RuntimeDirectoryEntry => ({
    manifest, instance, source: 'configured',
    probe: {
      kind: 'acp', instanceId: instance.instanceId, manifestId: manifest.id, transport: 'acp_stdio',
      version: '1.5.2', protocol: 'acp_stdio', admitted: false, admissionBlockers: [],
      capabilities: {
        supportsDirectChat: true, supportsPersistentThread: true, supportsMidTurnSteer: false,
        supportsApprovalBridge: 'callback', supportsMcpPassthrough: false, supportsBrowserNative: false,
        supportsResume: true, supportsCancel: true, supportsPreDispatchRoundLimit: false,
        supportsProcessTreeContainment: true, quotaSource: 'log', models: [], efforts: [],
      },
      admissionCode: diagnostic, diagnostic, installationPath: '/usr/local/bin/agy', elapsedMs: 4,
    },
  });
  for (const diagnostic of ['runtime_catalog_probe_timeout', 'runtime_acp_request_failed']) {
    const entry = probe(diagnostic);
    assert.equal(acpCatalogNotice(entry), 'failed');
    if (diagnostic === 'runtime_catalog_probe_timeout') assert.equal(engineState(entry), 'timedOut');
    const html = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
      entry, zh: true, isDefault: false, checking: false, modelCount: 0, actions: null, globalDefault: '设为默认',
      onChoosePath() {}, onProbe() {},
    }));
    assert.match(html, /未能拉取模型列表（探测超时或出错）/);
    assert.match(html, /重新探测/);
    assert.match(html, /改用本机路径/);
    const checking = renderToStaticMarkup(createElement(RuntimeEngineDetail, {
      entry, zh: true, isDefault: false, checking: true, modelCount: 0, actions: null, globalDefault: '设为默认',
      onChoosePath() {}, onProbe() {},
    }));
    assert.doesNotMatch(checking, /未能拉取模型列表/);
  }
});
