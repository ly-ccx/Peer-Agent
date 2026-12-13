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
const stubs: Record<string, unknown> = {
  react: React,
  'react/jsx-runtime': jsx,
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
        projectMatter: async () => ({ ok: true, version: 1, matterId: 'm-1', latestSeq: 0, events: [] }),
      },
    };
  }
  if (id.endsWith('/MarkdownDocument')) {
    return {
      MarkdownDocument: ({ content }: { content: string }) => React.createElement('div', { 'data-md': 'true' }, content),
    };
  }
  if (id.endsWith('/DirectToolApprovalCards')) return { DirectToolApprovalCards: () => null };
  if (id.endsWith('/BotRecoveryControl')) return { BotInputDeliveryControl: () => null };
  if (id.endsWith('/MatterLedgerControls')) return { MatterLedgerControls: () => React.createElement('div', { 'data-controls': 'true' }) };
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

test('MatterDossier renders 4 single-layer tabs with zero source-switch and empty report CTA to spec', () => {
  const { MatterDossier } = load(join(rendererSrc, 'project-agent/matter/MatterDossier.tsx')) as {
    MatterDossier: React.ComponentType<Record<string, unknown>>;
  };
  const html = renderToStaticMarkup(React.createElement(MatterDossier, {
    workspaceId: 'ws-1',
    matter: baseMatter,
    isZh: true,
    activities: blankSpamActivities,
    onRefresh: () => {},
  }));
  assert.doesNotMatch(html, /matter-source-switch/);
  assert.match(html, /data-dossier-tab="report"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="report"/);
  assert.match(html, /data-dossier-tab="spec"/);
  assert.match(html, /data-dossier-tab="diff"/);
  assert.match(html, /data-dossier-tab="timeline"/);
  assert.match(html, /尚未生成交付报告/);
  assert.match(html, /查看任务规格/);
  assert.match(html, /class="matter-doc-empty-cta"/);
});

test('MatterDossier honors spec, diff, and timeline deep links directly', () => {
  const { MatterDossier } = load(join(rendererSrc, 'project-agent/matter/MatterDossier.tsx')) as {
    MatterDossier: React.ComponentType<Record<string, unknown>>;
  };
  for (const target of ['spec', 'diff', 'timeline'] as const) {
    const html = renderToStaticMarkup(React.createElement(MatterDossier, {
      workspaceId: 'ws-1',
      matter: baseMatter,
      isZh: true,
      dossier: target,
      activities: blankSpamActivities,
      onRefresh: () => {},
    }));
    const selectedTab = new RegExp(`aria-selected="true"[^>]*data-dossier-tab="${target}"|data-dossier-tab="${target}"[^>]*aria-selected="true"`);
    assert.match(html, selectedTab, `expected ${target} tab selected`);
    if (target === 'timeline') {
      assert.match(html, /已合并 3 条重复状态同步/);
      assert.equal((html.match(/<li /g) ?? []).length, 2);
    }
  }
});

test('legacy matters without dossier artifacts still render an Activity frost card', () => {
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
  assert.match(html, /matter-frost-card/);
  assert.match(html, /matter-dossier-legacy/);
  assert.doesNotMatch(html, /role="tablist"/);
  assert.match(html, /已合并 3 条重复状态同步/);
  assert.match(html, /建立任务书/);
});

test('MatterDetailView embeds run link in stalled callout and omits duplicate Milestones section', () => {
  const { MatterDetailView } = load(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const html = renderToStaticMarkup(React.createElement(MatterDetailView, {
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
  }));
  assert.match(html, /matter-callout-card is-stalled/);
  assert.match(html, /等待主 Bot 回复/);
  assert.equal(html.match(/matter_delivery_report_rejected/g)?.length, 1);
  assert.match(html, /matter-callout-sublink/);
  assert.match(html, /执行记录 #1 · worktree/);
  assert.doesNotMatch(html, /<h3>关键进展<\/h3>/);
  assert.doesNotMatch(html, /matter-source-switch/);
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
