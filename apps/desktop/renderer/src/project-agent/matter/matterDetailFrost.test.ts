import assert from 'node:assert/strict';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsx from 'react/jsx-runtime';
import ts from 'typescript';
import type { Matter, MatterActivity } from '@peer-agent/protocol';

const require = createRequire(import.meta.url);
const rendererSrc = resolve(import.meta.dirname, '../..');
const cache = new Map<string, unknown>();
let buttonObserver: ((props: Record<string, unknown>) => void) | undefined;
let submitInput: ((request: Record<string, unknown>) => unknown) | undefined;
function observeButton(create: typeof jsx.jsx): typeof jsx.jsx {
  return (type, props, key) => {
    if (type === 'button') buttonObserver?.(props as Record<string, unknown>);
    return create(type, props, key);
  };
}
const stubs: Record<string, unknown> = {
  react: React,
  'react/jsx-runtime': { ...jsx, jsx: observeButton(jsx.jsx), jsxs: observeButton(jsx.jsxs) },
  'react-dom': { createPortal: (node: unknown) => node },
};

function stub(id: string): unknown | undefined {
  if (id.endsWith('?raw')) return '';
  if (id.endsWith('.css')) return {};
  if (id.includes('/ui/icons') || id.endsWith('/PeerIcon')) {
    return {
      PeerIcon: ({ name }: { name: string }) => React.createElement('span', { 'data-peer-icon': name }),
      CraftedObjectIcon: ({ kind }: { kind: string }) => React.createElement('span', { 'data-crafted-kind': kind }),
      resolveCraftedObjectKind: () => 'file',
    };
  }
  if (id.endsWith('/clientApi') || id.endsWith('/clientApi.ts')) {
    return {
      clientApi: {
        projectAgentSubmitInput: (request: Record<string, unknown>) => submitInput?.(request),
        projectMatter: async () => ({ ok: true, version: 1, matterId: 'm-1', latestSeq: 0, events: [] }),
      },
    };
  }
  if (id.endsWith('/MarkdownDocument')) {
    return {
      MarkdownDocument: ({ content }: { content: string }) => React.createElement('div', { 'data-md': 'true' }, content),
    };
  }
  if (id.endsWith('/MarkdownMessage')) {
    return {
      MarkdownMessage: ({ content }: { content: string }) => React.createElement('div', { 'data-md-msg': 'true', className: 'markdown-content' }, content),
    };
  }
  if (id.endsWith('/DirectToolApprovalCards')) return { DirectToolApprovalCards: () => null };
  if (id.endsWith('/BotRecoveryControl')) return { BotInputDeliveryControl: () => null };
  if (id.endsWith('/useRuntimeDirectory')) return { useRuntimeDirectory: () => ({ entries: [] }) };
  if (id.endsWith('/MatterObjects')) return { MatterObjects: () => React.createElement('div', { 'data-objects': 'true' }) };
  if (id.endsWith('/useCompositionGuard')) return { useCompositionGuard: () => ({ active: () => false, start() {}, end() {}, keyUp() {}, keyDown: () => false }) };
  return undefined;
}

function resolveModule(fromFile: string, id: string): string | null {
  if (!id.startsWith('.')) return null;
  const base = resolve(dirname(fromFile), id.split('?')[0] ?? id);
  const candidates = [`${base}.ts`, `${base}.tsx`, join(base, 'index.ts'), join(base, 'index.tsx'), base];
  return candidates.find(candidate => existsSync(candidate) && statSync(candidate).isFile()) ?? null;
}

function load(file: string): Record<string, unknown> {
  const cached = cache.get(file);
  if (cached) return cached as Record<string, unknown>;
  const exports: Record<string, unknown> = {};
  cache.set(file, exports);
  const output = ts.transpileModule(readFileSync(file, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022, allowJs: true },
    fileName: file.endsWith('.mjs') ? `${file}.js` : file,
  }).outputText;
  runInNewContext(output, {
    exports,
    require(id: string) {
      const replaced = stub(id);
      if (replaced) return replaced;
      if (id in stubs) return stubs[id];
      const local = resolveModule(file, id);
      if (local) return load(local);
      return require(id);
    },
    window: { clearTimeout() {}, setTimeout() { return 1; } },
    crypto: globalThis.crypto,
    TextEncoder: globalThis.TextEncoder,
    TextDecoder: globalThis.TextDecoder,
    URL: globalThis.URL,
    Intl: globalThis.Intl,
  }, { filename: file });
  return exports;
}

const baseMatter: Matter = {
  matterId: 'matter-365',
  number: 4,
  title: '[Smoke Test] 真实 worktree 派单与清理验证',
  goal: '验证真实 worktree 派单闭环',
  doneMeans: [{ id: 'c1', text: '验证真实 worktree 派单、读取、取消及 worktree 清理闭环', status: 'open' }],
  status: 'in_progress',
  needsYou: false,
  revision: 5,
  briefRevision: 1,
  cancelReason: null,
  cancelSettling: false,
  lastEffectiveChangeAt: '2026-12-10T00:25:00.000Z',
  origin: { kind: 'bot_chat' },
  deliveryHistory: [],
  specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 'aaa', bytes: 684, version: 1, createdAt: '2026-12-10T00:20:00.000Z' },
  latestSeq: 5,
};

const blankSpamActivities: MatterActivity[] = [
  { activityId: 'a1', seq: 1, kind: 'created', actorKind: 'user', body: '', payload: {}, createdAt: '2026-12-10T00:20:00.000Z' },
  { activityId: 'a2', seq: 2, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: '2026-12-10T00:21:00.000Z' },
  { activityId: 'a3', seq: 3, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: '2026-12-10T00:21:05.000Z' },
  { activityId: 'a4', seq: 4, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: '2026-12-10T00:21:10.000Z' },
  { activityId: 'a5', seq: 5, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: '2026-12-10T00:21:15.000Z' },
];

test('MatterDossier renders dynamic borderless tabs with zero empty tabs and zero source-switch', () => {
  const { MatterDossier } = load(join(rendererSrc, 'project-agent/matter/MatterDossier.tsx')) as {
    MatterDossier: React.ComponentType<Record<string, unknown>>;
  };
  const emptyArtifactsHtml = renderToStaticMarkup(React.createElement(MatterDossier, {
    workspaceId: 'ws-1',
    matter: baseMatter,
    isZh: true,
    activities: blankSpamActivities,
    onRefresh: () => {},
  }));
  assert.doesNotMatch(emptyArtifactsHtml, /matter-source-switch/);
  assert.doesNotMatch(emptyArtifactsHtml, /data-dossier-tab="report"/, 'must hide empty Report tab when no report exists');
  assert.doesNotMatch(emptyArtifactsHtml, /data-dossier-tab="diff"/, 'must hide empty Diff tab when no changes exist');
  assert.doesNotMatch(emptyArtifactsHtml, /data-dossier-tab="spec"/, 'spec lives inside Details tab');
  assert.match(emptyArtifactsHtml, /data-dossier-tab="timeline"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="timeline"/);
  assert.match(emptyArtifactsHtml, /data-dossier-tab="details"/);

  const populatedMatter: Matter = {
    ...baseMatter,
    latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'abc', bytes: 256, version: 1, createdAt: '2026-12-10T00:22:00.000Z' },
    diffSummary: { diffStatus: 'ready', truncated: false, filesChanged: 2, insertions: 14, deletions: 3 },
  };
  const populatedHtml = renderToStaticMarkup(React.createElement(MatterDossier, {
    workspaceId: 'ws-1',
    matter: populatedMatter,
    isZh: true,
    activities: blankSpamActivities,
    onRefresh: () => {},
  }));
  assert.doesNotMatch(populatedHtml, /matter-source-switch/);
  assert.match(populatedHtml, /data-dossier-tab="report"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="report"/);
  assert.match(populatedHtml, /data-dossier-tab="diff"/);
  assert.match(populatedHtml, /data-dossier-tab="timeline"/);
  assert.match(populatedHtml, /data-dossier-tab="details"/);
});

test('MatterDossier honors spec (-> details), diff, and timeline deep links directly', () => {
  const { MatterDossier } = load(join(rendererSrc, 'project-agent/matter/MatterDossier.tsx')) as {
    MatterDossier: React.ComponentType<Record<string, unknown>>;
  };
  const richMatter: Matter = {
    ...baseMatter,
    diffSummary: { diffStatus: 'ready', truncated: false, filesChanged: 1, insertions: 5, deletions: 1 },
  };
  for (const [target, expectedTab] of [['spec', 'details'], ['diff', 'diff'], ['timeline', 'timeline']] as const) {
    const html = renderToStaticMarkup(React.createElement(MatterDossier, {
      workspaceId: 'ws-1',
      matter: richMatter,
      isZh: true,
      dossier: target,
      activities: blankSpamActivities,
      onRefresh: () => {},
    }));
    const selectedTab = new RegExp(`aria-selected="true"[^>]*data-dossier-tab="${expectedTab}"|data-dossier-tab="${expectedTab}"[^>]*aria-selected="true"`);
    assert.match(html, selectedTab, `expected ${expectedTab} tab selected for deep link ${target}`);
    if (target === 'timeline') {
      assert.match(html, /已合并 3 条重复状态同步/);
      assert.equal((html.match(/<li /g) ?? []).length, 2);
    }
  }
});

test('legacy matters without dossier artifacts default straight to timeline with zero empty tabs or error banners', () => {
  const { MatterDossier } = load(join(rendererSrc, 'project-agent/matter/MatterDossier.tsx')) as {
    MatterDossier: React.ComponentType<Record<string, unknown>>;
  };
  const legacyMatter: Matter = {
    ...baseMatter,
    specArtifact: undefined,
    latestReportArtifact: undefined,
    latestDiffArtifact: undefined,
    latestSeq: 0,
  };
  const html = renderToStaticMarkup(React.createElement(MatterDossier, {
    workspaceId: 'ws-1',
    matter: legacyMatter,
    isZh: true,
    activities: blankSpamActivities,
    onRefresh: () => {},
  }));
  assert.doesNotMatch(html, /data-dossier-tab="report"|data-dossier-tab="diff"|data-dossier-tab="spec"/);
  assert.match(html, /data-dossier-tab="timeline"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="timeline"/);
  assert.match(html, /data-dossier-tab="details"/);
  assert.match(html, /已合并 3 条重复状态同步/);
  assert.match(html, /建立任务书/);
});

test('MatterDetailView shows single P3 focus slot on failure and consolidates run metadata inside Details tab', () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const commonProps = {
    workspaceId: 'ws-1',
    matterId: baseMatter.matterId,
    hidden: false,
    isZh: true,
    botName: 'peer-dev',
    i18n: createI18n('zh-CN'),
    workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
    onRun: () => {},
    onEvidence: () => {},
    read: {
      value: {
        matter: { ...baseMatter, lifecycleState: 'waiting_input', waitingOn: 'parent_bot', latestRunHostStatus: 'failed' },
        activities: blankSpamActivities,
        runs: [{
          sessionId: 'run-1',
          followUpEpoch: 0,
          role: 'worker',
          state: 'settled',
          hostStatus: 'failed',
          runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
          failureCode: 'matter_delivery_persist_failed',
          deliveryReasonCode: 'matter_delivery_report_rejected',
          git: { repo: 'Peer-Agent', baseBranch: 'main', baseSha: '447ce088', taskBranch: 'work/4', isolation: 'worktree' },
        }],
        nextActivitySeq: null,
        nextRunOffset: null,
      },
      messages: [],
      threadError: null,
      error: null,
      reload: async () => {},
      loadActivities: async () => {},
      loadRuns: async () => {},
    },
  };
  const html = renderToStaticMarkup(React.createElement(MatterDetailView, commonProps));
  assert.match(html, /data-matter-focus-slot="true"[^>]*data-priority="P3"/);
  assert.match(html, /等待主 Bot 回复/);
  assert.match(html, /执行现场 #1/);
  assert.doesNotMatch(html, /<h3>关键进展<\/h3>/);
  assert.doesNotMatch(html, /matter-source-switch/);
  assert.doesNotMatch(html, /matter-finalization/);
  assert.equal((html.match(/class="matter-btn-primary"/g) ?? []).length, 1);

  const detailsHtml = renderToStaticMarkup(React.createElement(MatterDetailView, { ...commonProps, dossier: 'details' }));
  for (const text of ['完成标准', '任务规格', '执行记录', '运行信息与外链', '执行引擎', 'Peer Core', 'work/4', '管理外链']) {
    assert.ok(detailsHtml.includes(text), `Details tab should include ${text}`);
  }
});

test('Matter failure receipts keep the task label in read-only views and show a chevron when actionable', () => {
  const { MatterFailureReceipt } = load(join(rendererSrc, 'project-agent/matter/MatterFailureReceipt.tsx')) as {
    MatterFailureReceipt: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const props = {
    receipt: {
      matterId: 'm-1', number: 10, title: 'Fix reply filters', transition: 'failed',
      failureStage: 'preflight', failureReasonCode: 'parent_conversation_owner_mismatch',
    },
    i18n: createI18n('en-US'),
  };
  const readonly = renderToStaticMarkup(React.createElement(MatterFailureReceipt, props));
  assert.match(readonly, /Execution failed to start/);
  assert.match(readonly, /belongs to another Bot or workspace/);
  assert.match(readonly, /<span class="matter-callout-desc">#10 · Fix reply filters<\/span>/);
  assert.doesNotMatch(readonly, /<button|chevronRight/);

  const actionable = renderToStaticMarkup(React.createElement(MatterFailureReceipt, { ...props, onOpen: () => {} }));
  assert.match(actionable, /<button[^>]*>.*View Matter.*#10.*Fix reply filters.*data-peer-icon="chevronRight"/);
});

test('Decision Gate references survive chat normalization, never entering the legacy decision ledger', () => {
  const { normalizeBotMessage, visibleBotMessages } = load(join(rendererSrc, 'project-agent/state/botConversationState.ts')) as
    typeof import('../state/botConversationState');
  const ref = { workspaceId: 'ws', matterId: 'release', gateId: 'gate' };
  const card = { cardId: 'card', kind: 'decision_gate', actions: [{ id: 'open_matter', payload: ref }] };
  const message = normalizeBotMessage({ id: 'card', kind: 'system_card', role: 'assistant', content: '', cards: [card] });
  assert.ok(message);
  assert.equal(visibleBotMessages([message])[0]?.cards[0]?.actions?.[0]?.payload, ref);
  const { matterLedgerDecisions } = load(join(rendererSrc, 'project-agent/matter/MatterLedgerDecision.tsx')) as
    typeof import('./MatterLedgerDecision');
  const asked: MatterActivity = { ...blankSpamActivities[0]!, kind: 'decision_asked', payload: { requestId: 'legacy' } };
  const gate = { ...asked, payload: { gateId: 'gate', requestId: 'other' } };
  const cards = matterLedgerDecisions([asked, gate, { ...gate, kind: 'decision_answered' }]);
  assert.equal(cards.length, 1);
  assert.equal(cards[0]?.[0], 'legacy');
});

test('Decision Gate renders inert Markdown and never exposes options for retired or cross-workspace references', () => {
  const { DecisionGateCard, ChatGate } = load(join(rendererSrc, 'project-agent/matter/DecisionGateCard.tsx')) as
    Record<string, React.ComponentType<Record<string, unknown>>>;
  const i18n = { t: (key: string) => key };
  const gate = { gateId: 'gate', matterId: 'release', workspaceId: 'ws', contextMd: '**Ready** <script>run()</script>',
    questions: [{ questionId: 'q', prompt: 'Release?', allowFreeText: false,
      options: [{ id: 'yes', label: 'Yes', recommended: true }, { id: 'no', label: 'No' }] }] };
  const render = (status: string) => renderToStaticMarkup(React.createElement(DecisionGateCard!, {
    surface: 'detail', i18n, draft: new Map(), gate: { ...gate, status },
  }));
  const open = render('open');
  assert.match(open, /<strong>Ready<\/strong> &lt;script&gt;/);
  assert.equal((open.match(/aria-pressed=/g) ?? []).length, 2);
  assert.doesNotMatch(open, /<textarea|gate.reply/);
  for (const state of ['cancelled', 'superseded', 'answered']) {
    assert.doesNotMatch(render(state), /<button|<textarea|Release\?/);
  }
  assert.equal(renderToStaticMarkup(React.createElement(ChatGate!, { workspaceId: 'other', payload: gate, i18n })), '');

  // Legacy sentinel contextMd values localize cleanly in both zh-CN and en-US and never leak raw enums.
  const { createI18n } = require('@peer-agent/i18n');
  const zhI18n = createI18n('zh-CN');
  const enI18n = createI18n('en-US');
  for (const [sentinel, zhExpected, enExpected] of [
    ['autonomous_chain_limit', /自主推进已达宿主安全上限/, /Autonomous progression reached the host safety limit/],
    ['autonomous_retry_limit', /自动重试已达上限/, /Automatic retries reached the limit/],
  ] as const) {
    const zhHtml = renderToStaticMarkup(React.createElement(DecisionGateCard!, {
      surface: 'chat', i18n: zhI18n, draft: new Map(), gate: { ...gate, status: 'open', contextMd: sentinel },
    }));
    const enHtml = renderToStaticMarkup(React.createElement(DecisionGateCard!, {
      surface: 'detail', i18n: enI18n, draft: new Map(), gate: { ...gate, status: 'open', contextMd: sentinel },
    }));
    assert.match(zhHtml, zhExpected);
    assert.doesNotMatch(zhHtml, new RegExp(sentinel));
    assert.match(enHtml, enExpected);
    assert.doesNotMatch(enHtml, new RegExp(sentinel));
  }
});

test('Decision Gate free text is nonempty and scoped to 2048 UTF-8 bytes per answer', () => {
  const { validGateAnswer } = load(join(rendererSrc, 'project-agent/state/useDecisionGate.ts')) as
    typeof import('../state/useDecisionGate');
  const valid = (text: string) => validGateAnswer({ questionId: 'q', text });
  assert.equal(valid(' '), false);
  assert.equal(valid('界'.repeat(682) + 'xx'), true);
  assert.equal(valid('界'.repeat(683)), false);
});

test('MatterDossier timeline shows live workerEvents progress bar for active running runs and folds repeated running spam', () => {
  const { MatterDossier } = load(join(rendererSrc, 'project-agent/matter/MatterDossier.tsx')) as {
    MatterDossier: React.ComponentType<Record<string, unknown>>;
  };
  const runningSpam: MatterActivity[] = [
    { activityId: 'a1', seq: 1, kind: 'created', actorKind: 'user', body: '', payload: {}, createdAt: '2026-12-13T09:00:00.000Z' },
    { activityId: 'a2', seq: 2, kind: 'status_changed', actorKind: 'host', body: '', payload: { state: 'running', hostStatus: 'running' }, createdAt: '2026-12-13T09:01:00.000Z' },
    { activityId: 'a3', seq: 3, kind: 'status_changed', actorKind: 'host', body: '', payload: { state: 'running', hostStatus: 'running' }, createdAt: '2026-12-13T09:01:05.000Z' },
    { activityId: 'a4', seq: 4, kind: 'status_changed', actorKind: 'host', body: '', payload: { state: 'running', hostStatus: 'running' }, createdAt: '2026-12-13T09:01:10.000Z' },
  ];
  const html = renderToStaticMarkup(React.createElement(MatterDossier, {
    workspaceId: 'ws-1',
    matter: baseMatter,
    isZh: true,
    dossier: 'timeline',
    activities: runningSpam,
    runs: [{
      sessionId: 'run-live-1',
      followUpEpoch: 0,
      role: 'worker',
      state: 'running',
      hostStatus: 'running',
      engine: 'antigravity_acp',
      model: 'gemini-4-neon',
      workerEvents: [
        { kind: 'tool', stepId: 's1', name: 'run_command', state: 'running' },
        { kind: 'text', preview: '正在核对 reconcile_runs 变更' },
      ],
    }],
    onRun: () => {},
    onRefresh: () => {},
  }));
  assert.match(html, /data-matter-live-progress/);
  assert.match(html, /<button[^>]*class="matter-live-progress is-interactive"/);
  assert.match(html, /当前执行进展/);
  assert.match(html, /antigravity_acp · gemini-4-neon/);
  assert.match(html, /正在调用工具 run_command/);
  assert.match(html, /正在核对 reconcile_runs 变更/);
  assert.match(html, /查看执行/);
  assert.match(html, /已合并 2 条重复状态同步/);
  assert.equal((html.match(/<li /g) ?? []).length, 2);

  const settledHtml = renderToStaticMarkup(React.createElement(MatterDossier, {
    workspaceId: 'ws-1',
    matter: baseMatter,
    isZh: true,
    dossier: 'timeline',
    activities: runningSpam,
    runs: [{
      sessionId: 'run-done-1',
      followUpEpoch: 0,
      role: 'worker',
      state: 'settled',
      hostStatus: 'result_ready',
    }],
    onRun: () => {},
    onRefresh: () => {},
  }));
  assert.doesNotMatch(settledHtml, /data-matter-live-progress/);
});

test('MatterDetailView renders live pulse, elapsed timer, and live action for active review phases vs static waiting and danger review_failed', () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const i18n = createI18n('zh-CN');
  const now = Date.now();
  const ago = (seconds: number) => new Date(now - seconds * 1_000).toISOString();

  const renderMatter = (options: {
    readonly matter: Partial<Matter>;
    readonly runs?: readonly Record<string, unknown>[];
    readonly activity?: Record<string, unknown> | null;
    readonly hidden?: boolean;
  }) => renderToStaticMarkup(React.createElement(MatterDetailView, {
    workspaceId: 'ws-1',
    matterId: baseMatter.matterId,
    hidden: options.hidden ?? false,
    isZh: true,
    botName: 'peer-dev',
    i18n,
    workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
    onRun: () => {},
    onEvidence: () => {},
    read: {
      value: {
        matter: { ...baseMatter, ...options.matter },
        activities: blankSpamActivities,
        runs: options.runs ?? [],
        nextActivitySeq: null,
        nextRunOffset: null,
      },
      messages: [],
      activity: options.activity ?? null,
      threadError: null,
      error: null,
      reload: async () => {},
      loadActivities: async () => {},
      loadRuns: async () => {},
    },
  }));

  // 1. Active reviewing with live tool activity (reading diff.json) and elapsed duration from activity.startedAt.
  const reviewingToolHtml = renderMatter({
    matter: {
      lifecycleState: 'in_review',
      candidateReview: { phase: 'reviewing', startedAt: ago(120) },
    },
    runs: [{ sessionId: 'r1', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready', updatedAt: ago(300) }],
    activity: {
      workspaceId: 'ws-1',
      conversationId: baseMatter.matterId,
      turnId: 'turn-rev',
      revision: 4,
      startedAt: ago(42),
      phase: 'tool',
      replyTo: [],
      replyText: '',
      segments: [{
        kind: 'tool',
        id: 'tc-diff',
        name: 'read_file',
        status: 'running',
        summary: 'artifacts/diff.json',
        startedAt: ago(5),
      }],
    },
  });
  assert.match(reviewingToolHtml, /data-matter-focus-slot="true"[^>]*data-priority="P2"[^>]*data-review-phase="reviewing"[^>]*data-active="true"/);
  assert.match(reviewingToolHtml, /class="matter-review-pulse"/);
  assert.doesNotMatch(reviewingToolHtml, /motion-spin/);
  assert.match(reviewingToolHtml, /matter-review-elapsed[^>]*>4[123]s<\/span>/);
  assert.match(reviewingToolHtml, /class="matter-review-live"[^>]*data-live-source="activity"/);
  assert.match(reviewingToolHtml, /正在阅读 diff\.json/);
  assert.match(reviewingToolHtml, /matter-ledger-status"[^>]*data-review-phase="reviewing"[^>]*data-active="true"/);

  // 2. Active reviewing with live thinking activity + completed tool steps.
  const reviewingStepsHtml = renderMatter({
    matter: {
      lifecycleState: 'in_review',
      candidateReview: { phase: 'reviewing', startedAt: ago(65) },
    },
    activity: {
      workspaceId: 'ws-1',
      conversationId: baseMatter.matterId,
      turnId: 'turn-rev-2',
      revision: 8,
      startedAt: ago(65),
      phase: 'thinking',
      replyTo: [],
      replyText: '',
      segments: [
        { kind: 'tool', id: 's1', name: 'read_file', status: 'done' },
        { kind: 'tool', id: 's2', name: 'read_file', status: 'done' },
        { kind: 'tool', id: 's3', name: 'git_query', status: 'done' },
      ],
    },
  });
  assert.match(reviewingStepsHtml, /class="matter-review-live"[^>]*data-live-source="activity"/);
  assert.match(reviewingStepsHtml, /正在整理思路 · 已推进 3 步/);

  // 3. Active verifying & submitting without live activity degrade gracefully to phase fallback and use candidateReview/run timestamps.
  const verifyingHtml = renderMatter({
    matter: {
      lifecycleState: 'working',
      candidateReview: { phase: 'verifying', startedAt: ago(19) },
    },
    runs: [{ sessionId: 'r2', followUpEpoch: 0, role: 'worker', state: 'running', hostStatus: 'verifying', updatedAt: ago(90) }],
  });
  assert.match(verifyingHtml, /data-matter-focus-slot="true"[^>]*data-priority="P2"[^>]*data-review-phase="verifying"[^>]*data-active="true"/);
  assert.match(verifyingHtml, /class="matter-review-pulse"/);
  assert.match(verifyingHtml, /matter-review-elapsed[^>]*>(?:1[89]s|20s)<\/span>/);
  assert.match(verifyingHtml, /class="matter-review-live"[^>]*data-live-source="phase"/);
  assert.match(verifyingHtml, /正在独立运行核验/);
  assert.match(verifyingHtml, /matter-ledger-status"[^>]*data-review-phase="verifying"[^>]*data-active="true"/);

  const submittingHtml = renderMatter({
    matter: {
      lifecycleState: 'in_review',
      candidateReview: { phase: 'submitting' },
    },
    runs: [{ sessionId: 'r3', followUpEpoch: 0, role: 'worker', state: 'running', hostStatus: 'result_ready', updatedAt: ago(12) }],
  });
  assert.match(submittingHtml, /data-matter-focus-slot="true"[^>]*data-priority="P2"[^>]*data-review-phase="submitting"[^>]*data-active="true"/);
  assert.match(submittingHtml, /matter-review-elapsed[^>]*>1[123]s<\/span>/);
  assert.match(submittingHtml, /class="matter-review-live"[^>]*data-live-source="phase"/);
  assert.match(submittingHtml, /执行者已交卷/);

  // 4. Waiting review stays static with clock icon (P3), while awaiting_confirmation promotes to P1 owner_confirm.
  const awaitingReviewHtml = renderMatter({
    matter: {
      lifecycleState: 'in_review',
      candidateReview: { phase: 'awaiting_review' },
    },
    runs: [{ sessionId: 'r4', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready', updatedAt: ago(50) }],
  });
  assert.equal(awaitingReviewHtml.match(/data-matter-focus-slot="true"/g)?.length, 1);
  assert.match(awaitingReviewHtml, /data-priority="P3"[^>]*data-review-phase="awaiting_review"/);
  assert.match(awaitingReviewHtml, /data-peer-icon="clock"/);
  assert.doesNotMatch(awaitingReviewHtml, /matter-review-pulse|matter-review-elapsed|matter-review-live/);

  const awaitingConfirmHtml = renderMatter({
    matter: {
      lifecycleState: 'in_review',
      candidateReview: { phase: 'awaiting_confirmation' },
    },
    runs: [{ sessionId: 'r4', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready', updatedAt: ago(50) }],
  });
  assert.equal(awaitingConfirmHtml.match(/data-matter-focus-slot="true"/g)?.length, 1);
  assert.match(awaitingConfirmHtml, /data-priority="P1"[^>]*data-slot-kind="owner_confirm"/);
  assert.doesNotMatch(awaitingConfirmHtml, /matter-review-pulse|matter-review-elapsed|matter-review-live/);

  // Finalization states flow into single focus slot (P2 queued/running, P3 exhausted, P4 zero big card when completed).
  for (const [kind, expected] of [
    ['queued', /已排队，等待主机器人收尾/],
    ['running', /主机器人正在收尾中/],
    ['exhausted', /验收唤醒异常/],
  ] as const) {
    const html = renderMatter({
      matter: { lifecycleState: 'in_review', candidateReview: { phase: 'awaiting_review' } },
      runs: [{ sessionId: 'r4', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready',
        finalizationState: { kind, attempts: 1, startedAt: ago(42), nextAttemptAt: Date.now() + 15000,
          lastErrorCode: 'model_transport_failed' } }],
    });
    assert.match(html, expected);
    assert.doesNotMatch(html, /class="matter-finalization"|model_transport_failed|model_timeout/);
  }
  const completedFinalHtml = renderMatter({
    matter: { lifecycleState: 'in_review', candidateReview: { phase: 'awaiting_review' } },
    runs: [{ sessionId: 'r4', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready',
      finalizationState: { kind: 'completed', attempts: 1, replyMessageId: 'msg-done' } }],
  });
  assert.doesNotMatch(completedFinalHtml, /class="matter-finalization"|主机器人已完成收尾/);
  assert.match(completedFinalHtml, /data-priority="P4"[^>]*data-slot-kind="settled_strip"/);

  // 5. Failed review uses danger focus slot styling, warning icon, guidance text, and hides raw reasonCode.
  const failedHtml = renderMatter({
    matter: {
      lifecycleState: 'in_review',
      candidateReview: { phase: 'review_failed', reasonCode: 'WAKE_RETRY_EXHAUSTED' },
    },
    runs: [{ sessionId: 'r5', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready' }],
  });
  assert.match(failedHtml, /class="matter-focus-slot tone-err"[^>]*data-review-phase="review_failed"/);
  assert.match(failedHtml, /role="alert"/);
  assert.doesNotMatch(failedHtml, /tone-err[^>]*data-active="true"/);
  assert.match(failedHtml, /data-peer-icon="warning"/);
  assert.match(failedHtml, /未能自动唤醒 peer-dev 进行验收/);
  assert.doesNotMatch(failedHtml, /WAKE_RETRY_EXHAUSTED/);
  assert.match(failedHtml, /matter-ledger-status"[^>]*data-review-phase="review_failed"/);
  assert.doesNotMatch(failedHtml, /matter-ledger-status"[^>]*data-active="true"/);
});

test('bot-matter.css enforces Frost pulse/ripple motion, review_failed danger tokens, hidden pause, reduced-motion, and forced-colors', () => {
  const css = readFileSync(join(rendererSrc, 'project-agent/styles/bot-matter.css'), 'utf8');
  assert.match(css, /\.matter-review-pulse\s*\{[\s\S]*animation:\s*motion-pulse-soft\s+var\(--za-motion-attention-pulse\)/);
  assert.match(css, /\.matter-review-pulse::after\s*\{[\s\S]*animation:\s*motion-ripple\s+var\(--za-motion-attention-pulse\)/);
  assert.match(css, /\.matter-ledger-status\[data-active="true"\]::before\s*\{[\s\S]*animation:\s*motion-pulse-soft\s+var\(--za-motion-attention-pulse\)/);
  assert.match(css, /\.matter-ledger-status\[data-active="true"\]::after\s*\{[\s\S]*animation:\s*motion-ripple\s+var\(--za-motion-attention-pulse\)/);
  assert.doesNotMatch(css, /\.matter-review-pulse[\s\S]*motion-spin/);
  assert.match(css, /\.matter-callout-card\.is-review\[data-active="true"\]\s*\{[\s\S]*color-mix\(in srgb,\s*var\(--state-warning\)/);
  assert.match(css, /\.matter-callout-card\.is-review\.is-review-failed\s*\{[\s\S]*background:\s*var\(--state-danger-soft\)/);
  assert.match(css, /\.matter-ledger-status:is\([^)]*\[data-review-phase="review_failed"\][^)]*\)\s*\{[\s\S]*--matter-status-dot:\s*var\(--state-danger\)/);
  assert.match(css, /\.matter-detail\[hidden\]\s+\.matter-review-pulse/);
  assert.match(css, /\.bot-work-panel\[aria-hidden="true"\]\s+\.matter-review-pulse/);
  assert.match(css, /@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{[\s\S]*\.matter-review-pulse[\s\S]*animation:\s*none[\s\S]*\.matter-review-pulse::after[\s\S]*display:\s*none/);
  assert.match(css, /@media\s*\(forced-colors:\s*active\)\s*\{[\s\S]*\.matter-review-pulse[\s\S]*\.matter-ledger-status::before/);
});

test('MatterDetailView renders criteria without Evidence buttons even when verification evidenceRefs exist', () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const verifiedMatter: Matter = {
    ...baseMatter,
    status: 'delivered',
    lifecycleState: 'done',
    doneMeans: [
      { id: 'c1', text: '完成标准清单保持简洁排版', status: 'met' },
      { id: 'c2', text: '旧规则项按计划豁免', status: 'waived' },
      { id: 'c3', text: '待补充回归用例', status: 'open' },
    ],
    review: {
      reviewId: 'rev-1',
      briefRevision: 1,
      candidateVersion: 'v1',
      reviewedAt: '2026-12-14T00:55:00.000Z',
      reviewedBy: 'peer-dev',
      candidate: { sessionId: 'run-1', followUpEpoch: 0, resultRevision: 'rev-1' },
      criteria: [
        { criterionId: 'c1', status: 'met', summary: '已核对完成', evidenceRefs: ['tool-result://call-1', 'edit_file', 'runs/run-1/report.md'] },
        { criterionId: 'c2', status: 'waived', summary: '已豁免', evidenceRefs: ['runs/run-1/report.md'] },
      ],
    },
    delivery: {
      summary: '已完成收口',
      deliveredAt: '2026-12-14T01:00:00.000Z',
      evidenceRefs: ['runs/run-1/report.md'],
      review: {
        reviewId: 'rev-1',
        briefRevision: 1,
        candidateVersion: 'v1',
        reviewedAt: '2026-12-14T00:55:00.000Z',
        reviewedBy: 'peer-dev',
        candidate: { sessionId: 'run-1', followUpEpoch: 0, resultRevision: 'rev-1' },
        criteria: [
          { criterionId: 'c1', status: 'met', summary: '已核对完成', evidenceRefs: ['tool-result://call-1', 'tool-result://call-2', 'edit_file'] },
          { criterionId: 'c2', status: 'waived', summary: '已豁免', evidenceRefs: ['tool-result://call-3'] },
        ],
      },
    },
  };
  for (const [locale, isZh, labels] of [
    ['zh-CN', true, ['已验', '已豁免', '待验']],
    ['en-US', false, ['Verified', 'Waived', 'Pending']],
  ] as const) {
    const narrowHtml = renderToStaticMarkup(React.createElement(MatterDetailView, {
      workspaceId: 'ws-1',
      matterId: verifiedMatter.matterId,
      hidden: false,
      isZh,
      botName: 'peer-dev',
      i18n: createI18n(locale),
      workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
      onRun: () => {},
      onEvidence: () => {},
      read: {
        value: {
          matter: verifiedMatter,
          activities: blankSpamActivities,
          runs: [{ sessionId: 'run-1', followUpEpoch: 0, planId: 'plan-1', role: 'worker', state: 'settled', hostStatus: 'result_ready' }],
          nextActivitySeq: null,
          nextRunOffset: null,
        },
        messages: [],
        threadError: null,
        error: null,
        reload: async () => {},
        loadActivities: async () => {},
        loadRuns: async () => {},
      },
    }));
    assert.doesNotMatch(narrowHtml, /matter-ledger-criteria/, 'criteria stay tucked in Details tab on narrow first screen');

    const html = renderToStaticMarkup(React.createElement(MatterDetailView, {
      workspaceId: 'ws-1',
      matterId: verifiedMatter.matterId,
      hidden: false,
      dossier: 'details',
      isZh,
      botName: 'peer-dev',
      i18n: createI18n(locale),
      workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
      onRun: () => {},
      onEvidence: () => {},
      read: {
        value: {
          matter: verifiedMatter,
          activities: blankSpamActivities,
          runs: [{ sessionId: 'run-1', followUpEpoch: 0, planId: 'plan-1', role: 'worker', state: 'settled', hostStatus: 'result_ready' }],
          nextActivitySeq: null,
          nextRunOffset: null,
        },
        messages: [],
        threadError: null,
        error: null,
        reload: async () => {},
        loadActivities: async () => {},
        loadRuns: async () => {},
      },
    }));
    const listMatch = html.match(/<ul class="matter-ledger-criteria[^"]*">[\s\S]*?<\/ul>/);
    assert.ok(listMatch, `expected .matter-ledger-criteria list for ${locale}`);
    const listHtml = listMatch[0];
    assert.match(listHtml, /完成标准清单保持简洁排版/);
    assert.match(listHtml, /旧规则项按计划豁免/);
    assert.match(listHtml, /待补充回归用例/);
    for (const label of labels) assert.match(listHtml, new RegExp(label));
    assert.doesNotMatch(listHtml, /<button\b/);
    assert.doesNotMatch(listHtml, /证据|Evidence|arrowUpRight/);
  }
  const css = readFileSync(join(rendererSrc, 'project-agent/styles/bot-matter.css'), 'utf8');
  assert.doesNotMatch(css, /\.matter-ledger-criteria\s+li\s*>\s*button/);
  assert.match(css, /\.matter-ledger-criteria\s+li\s*\{[^}]*grid-template-columns:\s*16px minmax\(0, 1fr\) auto/);
});

test('MatterSplit uses single-layer breadcrumb back nav, Frost evidence pane, hidden detail pane, and Escape close', () => {
  const { createI18n } = require('@peer-agent/i18n');
  const states: unknown[] = [];
  const refs: Array<{ current: unknown }> = [];
  let stateIndex = 0;
  let refIndex = 0;
  type OnEvidenceFn = (ref: string, turnId?: string, task?: { sessionId: string; planId: string; followUpEpoch: number }) => void;
  const captured: { onEvidence: OnEvidenceFn | null; detailHidden: boolean | undefined } = {
    onEvidence: null,
    detailHidden: undefined,
  };

  const hookReact = {
    ...React,
    useContext: () => null,
    useState<T>(initial: T | (() => T)) {
      const idx = stateIndex++;
      if (!(idx in states)) states[idx] = typeof initial === 'function' ? (initial as () => T)() : initial;
      const setState = (next: T | ((prev: T) => T)) => {
        states[idx] = typeof next === 'function' ? (next as (prev: T) => T)(states[idx] as T) : next;
      };
      return [states[idx], setState];
    },
    useRef<T>(initial: T) {
      const idx = refIndex++;
      if (!(idx in refs)) refs[idx] = { current: initial };
      return refs[idx];
    },
    useCallback<T extends (...args: never[]) => unknown>(fn: T) { return fn; },
    useId() { return 'matter-menu-test'; },
    useLayoutEffect(fn: () => void) { fn(); },
  };

  const splitFile = join(rendererSrc, 'project-agent/workspace/MatterSplit.tsx');
  const splitExports: Record<string, unknown> = {};
  const splitOut = ts.transpileModule(readFileSync(splitFile, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    fileName: splitFile,
  }).outputText;

  runInNewContext(splitOut, {
    exports: splitExports,
    require(id: string) {
      if (id === 'react') return hookReact;
      if (id === 'react/jsx-runtime') return jsx;
      if (id === '../state/TaskCancellation') return { TaskCancellationProvider: ({ children }: { children: React.ReactNode }) => children };
      if (id === '../../app/components/Overlay') return { Overlay: () => null };
      if (id === '../../clientApi') return { clientApi: {} };
      if (id === '../drawer/EvidenceView') {
        return {
          EvidenceView: ({ evidence }: { evidence: { evidenceRef: string } }) =>
            React.createElement('div', { 'data-evidence-view': evidence.evidenceRef }, evidence.evidenceRef),
        };
      }
      if (id === '../state/drawerState') return { readDrawerSession: () => null };
      if (id === '../state/botWorkState') return { indexBotWork: () => ({ byId: new Map(), groups: [], total: 0, running: 0, attention: 0 }) };
      if (id === './workspaceRead') return { useWorkspaceRead: () => ({ data: null, refresh() {} }) };
      if (id === '../../ui/icons') return { PeerIcon: ({ name }: { name: string }) => React.createElement('span', { 'data-peer-icon': name }) };
      if (id === '../matter/collaboration') return { matterForceCloseReason: () => '' };
      if (id === '../matter/MatterHandoffDialog') return { MatterHandoffDialog: () => null };
      if (id === '../state/matterDisplayState') return { matterPresentation: () => ({ display: 'running' }) };
      if (id === '../matter/matterState') {
        return {
          useMatterDetail: () => ({
            value: { matter: baseMatter, activities: [], runs: [], nextActivitySeq: null, nextRunOffset: null },
            reload: async () => {},
          }),
        };
      }
      if (id === '../../chat/state/compositionGuard') return { isImeKey: () => false };
      if (id === '../matter/MatterDetailView') {
        return {
          MatterDetailView: (props: { hidden: boolean; onEvidence: OnEvidenceFn }) => {
            captured.detailHidden = props.hidden;
            captured.onEvidence = props.onEvidence;
            return React.createElement('main', { className: 'matter-detail', hidden: props.hidden }, 'DETAIL_PANE');
          },
        };
      }
      if (id === '../conversation/ProjectionHistory') return {};
      if (id === '../state/useBotProjection') return { useProjection: () => undefined };
      throw new Error(`Unexpected require in MatterSplit test: ${id}`);
    },
    document: { activeElement: null },
    HTMLElement: class HTMLElement {},
    requestAnimationFrame(cb: () => void) { cb(); return 1; },
    crypto: globalThis.crypto,
  }, { filename: splitFile });

  const MatterSplit = splitExports.MatterSplit as (props: Record<string, unknown>) => React.ReactElement;
  let backCalls = 0;
  let closeCalls = 0;
  const renderSplit = (locale: 'zh-CN' | 'en-US') => {
    stateIndex = 0;
    refIndex = 0;
    const element = MatterSplit({
      target: { workspaceId: 'ws-1', matterId: baseMatter.matterId },
      full: false,
      hidden: false,
      embedded: true,
      onBack: () => { backCalls += 1; },
      onFull: () => {},
      onClose: () => { closeCalls += 1; },
      onRun: () => {},
      onOrigin: () => {},
      work: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
      i18n: createI18n(locale),
      botName: 'peer-dev',
    });
    return { element, html: renderToStaticMarkup(element) };
  };

  function findFirst(node: unknown, predicate: (el: React.ReactElement<Record<string, unknown>>) => boolean): React.ReactElement<Record<string, unknown>> | null {
    if (!node || typeof node !== 'object') return null;
    if (Array.isArray(node)) {
      for (const child of node) {
        const found = findFirst(child, predicate);
        if (found) return found;
      }
      return null;
    }
    const el = node as React.ReactElement<Record<string, unknown>>;
    if (el.props && predicate(el)) return el;
    return el.props && 'children' in el.props ? findFirst(el.props.children, predicate) : null;
  }

  // 1. Default state: compact `< 工作现场 / #4` breadcrumb, strictly 3 icon buttons, zero standalone topbar archive text button.
  const closedZh = renderSplit('zh-CN');
  assert.match(closedZh.html, /工作现场/);
  assert.match(closedZh.html, /matter-crumb-num">#4<\/span>/);
  assert.doesNotMatch(closedZh.html, /历史归档/, 'archive button moved into overflow menu');
  assert.equal((closedZh.html.match(/<div class="matter-ledger-tools">[\s\S]*?<\/div>/)?.[0].match(/<button\b/g) ?? []).length, 3);
  assert.doesNotMatch(closedZh.html, /matter-evidence-pane|data-evidence-open|查看内容/);
  assert.equal(captured.detailHidden, false);
  assert.ok(captured.onEvidence);

  // 2. Open evidence: single-layer breadcrumb (< 任务书 #4 / 查看内容), no duplicate 返回任务书, Frost pane wraps EvidenceView, detail pane hidden.
  captured.onEvidence('runs/run-1/report.md', undefined, { sessionId: 'run-1', planId: 'plan-1', followUpEpoch: 0 });
  const openZh = renderSplit('zh-CN');
  assert.match(openZh.html, /data-evidence-open="true"/);
  assert.match(openZh.html, /<nav[^>]*>[\s\S]*?<button[^>]*>[\s\S]*?任务书 #4<\/span><\/button>[\s\S]*?查看内容<\/span><\/nav>/);
  assert.doesNotMatch(openZh.html, /工作现场|返回任务书|Back to dossier/);
  assert.match(openZh.html, /<section class="matter-evidence-pane"[\s\S]*?<div class="matter-evidence-body"><div data-evidence-view="runs\/run-1\/report\.md">/);
  assert.match(openZh.html, /<main class="matter-detail" hidden="">/);
  assert.equal(captured.detailHidden, true);

  // English copy when evidence is open.
  const openEn = renderSplit('en-US');
  assert.match(openEn.html, /<nav[^>]*>[\s\S]*?<button[^>]*>[\s\S]*?Matter #4<\/span><\/button>[\s\S]*?View content<\/span><\/nav>/);
  assert.doesNotMatch(openEn.html, /Back to dossier|Work panel/);

  // 3. Clicking the top breadcrumb back button closes evidence directly without invoking onBack.
  const headerNav = findFirst(openZh.element, el => el.type === 'nav');
  const backButton = findFirst(headerNav, el => el.type === 'button');
  assert.ok(backButton && typeof backButton.props.onClick === 'function');
  (backButton.props.onClick as () => void)();
  const afterBack = renderSplit('zh-CN');
  assert.equal(backCalls, 0);
  assert.doesNotMatch(afterBack.html, /matter-evidence-pane|data-evidence-open/);
  assert.equal(captured.detailHidden, false);

  // 4. Pressing Escape closes evidence without calling onClose; pressing Escape again calls onClose.
  captured.onEvidence!('runs/run-1/report.md');
  const reopened = renderSplit('zh-CN');
  assert.match(reopened.html, /data-evidence-open="true"/);
  let prevented = false;
  let stopped = false;
  (reopened.element.props as { onKeyDown: (e: unknown) => void }).onKeyDown({
    key: 'Escape',
    defaultPrevented: false,
    nativeEvent: {},
    preventDefault() { prevented = true; },
    stopPropagation() { stopped = true; },
  });
  assert.equal(prevented, true);
  assert.equal(stopped, true);
  assert.equal(closeCalls, 0);
  const afterEsc = renderSplit('zh-CN');
  assert.doesNotMatch(afterEsc.html, /matter-evidence-pane|data-evidence-open/);
  assert.equal(captured.detailHidden, false);

  (afterEsc.element.props as { onKeyDown: (e: unknown) => void }).onKeyDown({
    key: 'Escape',
    defaultPrevented: false,
    nativeEvent: {},
    preventDefault() {},
    stopPropagation() {},
  });
  assert.equal(closeCalls, 1);

  const css = readFileSync(join(rendererSrc, 'project-agent/styles/bot-matter.css'), 'utf8');
  assert.match(css, /\.matter-evidence-pane\s*\{[\s\S]*flex:\s*1;[\s\S]*min-height:\s*0;[\s\S]*overflow:\s*auto;[\s\S]*background:\s*var\(--paper-sheet\);/);
  assert.match(css, /\.matter-evidence-body\s*\{[\s\S]*padding:\s*var\(--space-4\)\s+var\(--space-4\)\s+var\(--space-5\);/);
  assert.match(css, /\.matter-detail-layer\[data-evidence-open="true"\]\s*>\s*\.matter-detail,\s*\.ws-matter\[data-evidence-open="true"\]\s*>\s*\.matter-detail\s*\{\s*display:\s*none;\s*\}/);
});

test('Finalization keeps progress and report visible and calls back with the committed reply', () => {
  const { Finalization } = load(join(rendererSrc, 'project-agent/matter/Finalization.tsx')) as {
    Finalization: React.ComponentType<Record<string, unknown>>;
  };
  let opened = '';
  let click: (() => void) | undefined;
  buttonObserver = props => { if (props.children === '查看收尾回复') click = props.onClick as () => void; };
  try {
    for (const [kind, label] of Object.entries({
      exhausted: '重试收尾（保留现有报告）', queued: '已排队，等待主机器人收尾…',
      running: '主机器人正在收尾中…', completed: '主机器人已完成收尾', superseded: '任务协调会话绑定异常',
    })) {
      const finalizationState = { kind, canRetry: true, attempts: kind === 'queued' ? 0 : 3, manualRetries: 1, replyMessageId: 'reply-179',
        summary: '已核验', latestFailureCode: 'coordination_binding_invalid' };
      const html = renderToStaticMarkup(React.createElement(Finalization, {
        zh: true, run: { reportPath: 'report.md', finalizationState }, onReply: (id: string) => { opened = id; },
      }));
      assert.ok(html.includes(label) && html.includes('完整报告（report.md）'), html);
      assert.equal(html.includes('查看收尾回复'), kind === 'completed');
      assert.doesNotMatch(html, /coordination_binding_invalid/);
    }
    click?.();
    assert.equal(opened, 'reply-179');
  } finally { buttonObserver = undefined; }
});

test('MatterDetailView retains the rerun lock after input acknowledgement', async () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const ids: unknown[] = [];
  let click: (() => void) | undefined;
  buttonObserver = props => { if (props.children === '重新执行') click = props.onClick as () => void; };
  submitInput = request => { ids.push(request.inputId); return { ok: true, input: request }; };
  try {
    renderToStaticMarkup(React.createElement(MatterDetailView, {
      workspaceId: 'ws', matterId: baseMatter.matterId, isZh: true, i18n: require('@peer-agent/i18n').createI18n('zh-CN'),
      workIndex: { byId: new Map(), groups: [] }, read: { reload: async () => {}, messages: [], value: {
        matter: { ...baseMatter, latestRunHostStatus: 'failed' }, activities: [], runs: [{
          sessionId: 'old', followUpEpoch: 0, state: 'settled', hostStatus: 'failed', role: 'worker',
        }], nextRunOffset: null, nextActivitySeq: null,
      } },
    }));
    assert.ok(click);
    for (let i = 0; i < 4; i++) { click(); await Promise.resolve(); }
    assert.equal(ids.length, 1);
    assert.equal(typeof ids[0], 'string');
  } finally { buttonObserver = undefined; submitInput = undefined; }
});

test('Matter question names the same responder in the cover and wait banner', () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const render = (locale: string, waitingOn?: string) => renderToStaticMarkup(React.createElement(MatterDetailView, {
    workspaceId: 'ws-1', matterId: baseMatter.matterId, botName: 'Bot', hidden: false,
    isZh: locale === 'zh-CN', i18n: createI18n(locale),
    workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
    read: {
      value: {
        matter: {
          ...baseMatter, status: 'waiting', lifecycleState: 'waiting_input', waitingOn,
          waiting: { reason: 'Waiting for the linked Worker to resume', source: { kind: 'worker_coordination', ref: 'run-58' } },
        },
        activities: [], runs: [], nextActivitySeq: null, nextRunOffset: null,
      },
      messages: [], threadError: null, error: null,
    },
  }));
  const zh = render('zh-CN', 'parent_bot');
  assert.match(zh, /matter-lifecycle-hint">等待主 Bot 回复/);
  assert.match(zh, /等待中<\/span><\/span><\/div><p class="matter-focus-sub is-clamped">协作助手已提问，等待主 Bot 回复/);
  assert.doesNotMatch(zh, /等待关联的协作助手恢复执行/);
  assert.match(render('en-US', 'parent_bot'), /Worker asked a question and is waiting for the main Bot to reply/);
  for (const waiting of [undefined, 'external']) {
    assert.match(render('zh-CN', waiting), /等待关联的协作助手恢复执行/);
  }
});

test('ProjectionRail returns null and renders no empty container when snapshot has zero rail events', () => {
  const { ProjectionRail } = load(join(rendererSrc, 'project-agent/conversation/ProjectionSurfaces.tsx')) as {
    ProjectionRail: React.ComponentType;
  };
  const { ProjectionContext } = load(join(rendererSrc, 'project-agent/state/useBotProjection.ts')) as {
    ProjectionContext: React.Context<unknown>;
  };
  const value = {
    active: true,
    locale: 'zh',
    snapshot: {
      schemaVersion: 1,
      generation: 1,
      snapshotSeq: 5,
      logicalConversationId: 'logical-1',
      segmentNo: 1,
      items: [],
      attempts: [],
      rail: [],
      actions: [],
      tombstones: [],
      resetRequired: false,
    },
    actions: [],
    busy: undefined,
    blocked: undefined,
    notice: undefined,
    act: async () => 'ok',
    refresh: async () => {},
  };
  assert.equal(
    renderToStaticMarkup(
      React.createElement(ProjectionContext.Provider, { value }, React.createElement(ProjectionRail)),
    ),
    '',
  );
});

test('MatterDetailView renders interactive P1 DecisionGateCard for settled breaker Matter without leaking internal enums', () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const html = renderToStaticMarkup(React.createElement(MatterDetailView, {
    workspaceId: 'ws-1',
    matterId: 'matter-breaker-3',
    botName: '大皮',
    hidden: false,
    isZh: true,
    i18n: createI18n('zh-CN'),
    workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
    read: {
      value: {
        matter: {
          ...baseMatter,
          matterId: 'matter-breaker-3',
          number: 3,
          status: 'waiting',
          needsYou: true,
          actions: { send: true, comment: true, answer: false, export: true, cancel: true, reopen: false },
          waiting: { reason: 'autonomous_chain_limit', source: { kind: 'user_decision', ref: 'gate-breaker-3' } },
          openGate: {
            gateId: 'gate-breaker-3',
            matterId: 'matter-breaker-3',
            workspaceId: 'ws-1',
            expectedMatterVersion: 3,
            version: 1,
            status: 'open',
            contextMd: '连续 3 轮后台任务未取得实质进展，宿主已暂停自动派发下一步，请决定是否重置计数并继续。',
            questions: [{
              questionId: 'autonomous_chain_continue',
              prompt: '连续 3 轮自主推进未取得实质进展，已暂停自动派发，是否继续？',
              options: [
                { id: 'continue_autonomous', label: '继续自主推进（清零计数）', recommended: true },
                { id: 'pause_for_review', label: '先停下，由我查看当前进展', recommended: false },
              ],
              allowFreeText: true,
            }],
            createdAt: '2026-12-18T02:00:00.000Z',
            updatedAt: '2026-12-18T02:00:00.000Z',
          },
          presentation: {
            phase: 'needs_user',
            tone: 'warn',
            badgeLabel: { zh: '需要你', en: 'Needs you' },
            detailLine: { zh: '等待你拍板确认', en: 'Waiting for your decision' },
            attentionFlags: ['zero_tool_execution'],
            actions: [
              { actionId: 'decision_gate-gate-breaker-3', kind: 'answer_gate', label: { zh: '立即处理', en: 'Respond' }, enabled: true, priority: 1 },
              { actionId: 'open_detail-matter-breaker-3', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 50 },
            ],
          },
        },
        activities: [],
        runs: [{ sessionId: 'run-3', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready' }],
        nextActivitySeq: null,
        nextRunOffset: null,
      },
      messages: [],
      threadError: null,
      error: null,
    },
  }));
  assert.match(html, /data-matter-focus-slot="true"[^>]*data-priority="P1"/);
  assert.match(html, /decision-gate-card/);
  assert.match(html, /连续 3 轮后台任务未取得实质进展/);
  assert.match(html, /继续自主推进（清零计数）/);
  assert.doesNotMatch(html, /<button[^>]*disabled[^>]*class="decision-gate-option"|<button[^>]*class="decision-gate-option"[^>]*disabled/);
  assert.doesNotMatch(html, /autonomous_chain_limit|autonomous_retry_limit|zero_tool_execution/);
});
