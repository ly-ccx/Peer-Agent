import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import * as preferences from '../../chat/state/preferences.ts';
import * as runtimeBrandCatalog from '../runtimeBrandCatalog.ts';

function loadModule<T = Record<string, unknown>>(name: string, imports: Record<string, unknown>): T {
  const exports: Record<string, unknown> = {};
  runInNewContext(ts.transpileModule(readFileSync(new URL(name, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  return exports as T;
}

const react = await import('react');
const jsx = await import('react/jsx-runtime');
const protocol = await import('@peer-agent/protocol');
const icons = {
  PeerIcon: (props: { name?: string; size?: number }) => createElement('svg', { 'data-icon': props.name, width: props.size }),
};
const executorMod = loadModule<typeof import('../ExecutorIcon')>('../ExecutorIcon.tsx', {
  react, 'react/jsx-runtime': jsx,
  './runtimeBrandCatalog': runtimeBrandCatalog,
  './styles/runtime-brand-icon.css': {},
});
const primitives = loadModule<typeof import('./MatterPrimitives')>('./MatterPrimitives.tsx', {
  '@peer-agent/protocol': protocol,
  './collaboration': await import('./collaboration.ts'),
  'react/jsx-runtime': jsx,
  '../../chat/state/preferences': preferences,
  '../runtimeBrandCatalog': runtimeBrandCatalog,
  '../../ui/icons': icons,
});
const { MatterBreadcrumb } = loadModule<{ MatterBreadcrumb: React.ComponentType<Record<string, unknown>> }>('./MatterBreadcrumb.tsx', {
  react, 'react/jsx-runtime': jsx,
  '../../clientApi': { clientApi: {} },
  '../ExecutorIcon': executorMod,
  '../../ui/icons': icons,
  './MatterPrimitives': primitives,
  './matterState': { matterDisplayTitle: (matter: { number: number; title: string }) => `#${matter.number} ${matter.title}` },
});

const matter = { matterId: 'm1', number: 12, title: '核对发布清单' };
const run = { sessionId: 'run', followUpEpoch: 0, role: 'worker', state: 'settled' };
const defaultSession = {
  sessionId: 'run', title: '', status: 'settled', statusLabel: '', spawnedAt: '', conversationId: '',
  anchorMessageId: '', modelLabel: 'Claude Opus 4.6', modelEffort: 'high', summary: '', evidenceRefs: [], progress: '',
};

function render(
  isZh: boolean,
  inspectorOpen: boolean,
  overrides?: {
    matter?: { matterId: string; number: number; title: string };
    run?: Record<string, unknown>;
    session?: Record<string, unknown>;
  },
) {
  return renderToStaticMarkup(createElement(MatterBreadcrumb, {
    workspaceId: 'desktop',
    botName: 'Peer',
    matter: overrides?.matter ?? matter,
    run: overrides?.run ?? run,
    session: overrides && 'session' in overrides ? overrides.session : defaultSession,
    isZh,
    titleId: 'crumb',
    onBot() {},
    onMatter() {},
    onEvidence() {},
    inspectorOpen,
    inspectorId: 'inspector',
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

test('deduplicates run breadcrumb title when session.title repeats matter.title (with or without #N prefix)', () => {
  const dupZh = render(true, false, {
    run: { ...run, role: 'worker', followUpEpoch: 0 },
    session: { ...defaultSession, title: '核对发布清单' },
  });
  assert.equal(dupZh.match(/核对发布清单/g)?.length, 2, 'matter button title + text only, not repeated in h1');
  assert.match(dupZh, /<h1[^>]*class="matter-breadcrumb-current matter-role"[^>]*>.*<span>协作助手<\/span><\/h1>/);

  const prefixedDup = render(true, false, {
    run: { ...run, role: 'worker', executionMode: 'read_only_review', followUpEpoch: 1 },
    session: { ...defaultSession, title: '#12 核对发布清单' },
  });
  assert.match(prefixedDup, /<span>审阅 · 第 2 轮<\/span>/);

  const dupEn = render(false, false, {
    matter: { matterId: 'm1', number: 12, title: 'Verify release checklist' },
    run: { ...run, role: 'worker', followUpEpoch: 2 },
    session: { ...defaultSession, title: '#12 Verify release checklist' },
  });
  assert.match(dupEn, /<span>Worker · Round 3<\/span>/);

  const distinct = render(true, false, {
    run: { ...run, role: 'worker', followUpEpoch: 0 },
    session: { ...defaultSession, title: '核对 macOS 签名产物' },
  });
  assert.match(distinct, /<span>核对 macOS 签名产物<\/span>/);
});

test('falls back to run.engine for ExecutorIcon and run.model/effort for the model chip without missing-model placeholders', () => {
  // Preflight failure with empty session model/effort and no runtimeIdentity
  const antigravity = render(true, false, {
    run: {
      sessionId: 'run-preflight', followUpEpoch: 0, role: 'worker', state: 'failed',
      failureStage: 'preflight', failureCode: 'runtime_capability_mismatch',
      engine: 'antigravity_acp', model: 'gemini-4-neon', effort: 'xhigh',
    },
    session: { ...defaultSession, title: '核对发布清单', modelLabel: '', modelEffort: undefined },
  });
  assert.match(antigravity, /data-runtime-brand="antigravity-acp"/);
  assert.doesNotMatch(antigravity, /data-runtime-brand="peer"/);
  assert.match(antigravity, /class="matter-chip matter-breadcrumb-model"[^>]*>gemini-4-neon · 超高<\/span>/);
  assert.doesNotMatch(antigravity, /模型缺失|强度缺失|Model unavailable|Effort unavailable/);

  const codexEn = render(false, false, {
    run: { sessionId: 'run-codex', followUpEpoch: 0, role: 'worker', state: 'failed', engine: 'codex_cli', model: 'gpt-5.4', effort: 'high' },
    session: undefined,
  });
  assert.match(codexEn, /data-executor-kind="codex"/);
  assert.match(codexEn, /data-runtime-brand="codex-acp"/);
  assert.match(codexEn, /gpt-5\.4 · High<\/span>/);

  const claude = render(true, false, {
    run: { sessionId: 'run-claude', followUpEpoch: 0, role: 'worker', state: 'failed', engine: 'claude_code', model: 'claude-sonnet-4-6' },
    session: undefined,
  });
  assert.match(claude, /data-executor-kind="claude-code"/);
  assert.match(claude, /data-runtime-brand="claude-acp"/);
  assert.match(claude, />claude-sonnet-4-6<\/span>/);
  assert.doesNotMatch(claude, /强度缺失|Effort unavailable/);

  const customAcp = render(true, false, {
    run: { sessionId: 'run-acp', followUpEpoch: 0, role: 'worker', state: 'failed', engine: 'custom_acp' },
    session: undefined,
  });
  assert.match(customAcp, /data-executor-kind="acp"/);
  assert.match(customAcp, /data-runtime-brand="cube"/);
  assert.doesNotMatch(customAcp, /matter-breadcrumb-model/);
  assert.doesNotMatch(customAcp, /模型缺失|强度缺失|Model unavailable|Effort unavailable/);

  // Direct helper checks including runtimeIdentity fallback & backward-compatible 2-arg signature
  assert.equal(primitives.matterRunModel({ ...defaultSession, modelLabel: 'Claude Opus 4.6', modelEffort: undefined }, true), 'Claude Opus 4.6');
  assert.equal(primitives.matterRunModel(undefined, true), '');
  assert.equal(primitives.matterRunModel(undefined, false, {
    ...run,
    runtimeIdentity: {
      runRuntimeKind: 'codex', runtimeInstanceId: 'codex-1', model: 'gpt-5.4', effort: 'xhigh',
      profileRevision: null, accountScope: null, accountUsageRevision: null, worktreeId: null,
      runId: 'r1', turnId: 't1', attemptId: 'a1',
    },
  }), 'gpt-5.4 · Extra high');
});

test('the Matter subline localizes a linked Worker wait without rewriting custom reasons', () => {
  const row = { waitReason: 'Waiting for the linked Worker to resume' } as Parameters<typeof primitives.matterSubline>[0];
  assert.equal(primitives.matterSubline(row, true), '等待关联的协作助手恢复执行');
  assert.equal(primitives.matterSubline({ ...row, waitReason: '构建完成' }, true), '等 构建完成');
});
