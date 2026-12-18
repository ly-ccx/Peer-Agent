import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsx from 'react/jsx-runtime';
import ts from 'typescript';
import type {
  DecisionGate,
  Matter,
  MatterPresentationV1,
  MatterRun,
} from '@peer-agent/protocol';
import * as focusSlot from './focusSlot.ts';
import * as matterDisplayState from '../state/matterDisplayState.ts';

const require = createRequire(import.meta.url);
const rendererSrc = resolve(dirname(new URL(import.meta.url).pathname), '../..');

function makeMatter(overrides: Partial<Matter> = {}): Matter {
  return {
    matterId: 'matter-58',
    number: 58,
    title: '端云能力代理重构任务书详情',
    goal: '收敛三段式单焦点槽',
    doneMeans: [
      { id: 'c1', text: '首屏仅保留单一焦点槽', status: 'met' },
      { id: 'c2', text: '双主题 Retina 截图验收通过', status: 'open' },
    ],
    status: 'in_progress',
    needsYou: false,
    revision: 3,
    briefRevision: 1,
    latestSeq: 5,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-18T02:00:00.000Z',
    origin: { kind: 'bot_chat' },
    deliveryHistory: [],
    ...overrides,
  };
}

function makeRun(overrides: Partial<MatterRun> = {}): MatterRun {
  return {
    sessionId: 'run-1',
    followUpEpoch: 0,
    role: 'worker',
    state: 'settled',
    hostStatus: 'result_ready',
    ...overrides,
  };
}

function makeBaseInput(overrides: Partial<focusSlot.MatterFocusSlotInput> = {}): focusSlot.MatterFocusSlotInput {
  const matter = overrides.matter ?? makeMatter();
  const runs = overrides.runs ?? [makeRun()];
  const presentation = overrides.presentation;
  const presented = overrides.presented ?? matterDisplayState.matterPresentation(matter);
  return {
    matter,
    runs,
    presentation,
    presented,
    isReviewActive: false,
    isReviewFailed: false,
    awaitingConfirmation: false,
    ownerWait: false,
    finalizing: false,
    recoverable: false,
    hasMainChatReply: false,
    canReopen: false,
    isZh: true,
    botName: '大皮',
    ...overrides,
  };
}

const RAW_INTERNAL_ENUMS = /\b(effect_unknown|dirty_worktree|uncommitted_worktree_changes|conditional_fix|research_report|code_patch|git_worktree|reconcile_unknown|legacy_compat|autonomous_chain_limit|autonomous_retry_limit|zero_tool_execution|partial_execution_with_denials)\b/;

function loadMatterComponent(file: string) {
  const cache = new Map<string, Record<string, unknown>>();
  const load = (target: string): Record<string, unknown> => {
    if (cache.has(target)) return cache.get(target)!;
    const exports: Record<string, unknown> = {};
    cache.set(target, exports);
    const out = ts.transpileModule(readFileSync(target, 'utf8'), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
      fileName: target,
    }).outputText;
    runInNewContext(out, {
      exports,
      require(id: string) {
        if (id === 'react') return React;
        if (id === 'react/jsx-runtime') return jsx;
        if (id.endsWith('.css')) return {};
        if (id === '@peer-agent/protocol' || id === '@peer-agent/i18n') return require(id);
        if (id.endsWith('/clientApi')) {
          return {
            clientApi: {
              projectMatter: async () => ({ ok: true, events: [], latestSeq: 0 }),
              projectAgentSubmitInput: async () => ({ ok: true }),
            },
          };
        }
        if (id.endsWith('/ui/icons')) {
          return {
            PeerIcon: ({ name }: { name: string }) => React.createElement('span', { 'data-peer-icon': name }),
            CraftedObjectIcon: ({ kind }: { kind: string }) => React.createElement('span', { 'data-crafted-kind': kind }),
          };
        }
        if (id.endsWith('/MarkdownDocument')) {
          return {
            MarkdownDocument: ({ content }: { content: string }) => React.createElement('div', { className: 'md-doc' }, content),
          };
        }
        if (id.endsWith('/MarkdownMessage')) {
          return {
            MarkdownMessage: ({ content }: { content: string }) => React.createElement('div', { className: 'md-msg' }, content),
          };
        }
        if (id.endsWith('/DirectToolApprovalCards')) {
          return {
            DirectToolApprovalCards: ({ cards }: { cards: readonly { cardId: string; title?: string }[] }) =>
              React.createElement('div', { 'data-approval-cards': cards.map(c => c.cardId).join(',') }, cards.map(c => c.title).join('')),
            useDirectToolApprovalCards: () => [],
          };
        }
        if (id.endsWith('/useBotProjection')) return { useProjection: () => undefined };
        if (id.endsWith('/TaskCancellation')) return { useTaskCancellation: () => null };
        if (id.endsWith('/visibleClock')) return { subscribeVisibleClock: () => () => {} };
        if (id.endsWith('/useCompositionGuard')) return { useCompositionGuard: () => ({ start() {}, end() {}, keyUp() {}, keyDown: () => false }) };
        if (id.endsWith('/useLiveToolReveal')) return { useLiveToolReveal: (v: unknown) => v };
        if (id.endsWith('/BotRecoveryControl')) return { BotInputDeliveryControl: () => null };
        if (id.endsWith('/useRuntimeDirectory')) return { useRuntimeDirectory: () => ({ entries: [], loading: false }) };
        if (id.endsWith('/ProjectionHistory')) return { LegacyOrigin: () => null };
        if (id.endsWith('/MatterEvidence')) {
          return {
            MatterEvidence: () => null,
            MatterSettledEvidence: () => null,
            matterEvidenceTask: () => undefined,
          };
        }
        if (id.startsWith('.')) {
          const base = resolve(dirname(target), id);
          for (const candidate of [`${base}.ts`, `${base}.tsx`, base]) {
            if (existsSync(candidate)) return load(candidate);
          }
        }
        return require(id);
      },
      window: {
        clearTimeout() {},
        setTimeout: () => 1,
        dispatchEvent() {},
        addEventListener() {},
        removeEventListener() {},
      },
      document: { activeElement: null },
      HTMLElement: class HTMLElement {},
      CustomEvent: class {
        type: string;
        detail?: unknown;
        constructor(type: string, init?: { detail?: unknown }) {
          this.type = type;
          this.detail = init?.detail;
        }
      },
      requestAnimationFrame: (cb: () => void) => { cb(); return 1; },
      crypto: globalThis.crypto,
      TextEncoder: globalThis.TextEncoder,
      TextDecoder: globalThis.TextDecoder,
      URL: globalThis.URL,
      Intl: globalThis.Intl,
    }, { filename: target });
    return exports;
  };
  return load(file);
}

test('selectMatterFocusSlot enforces P1 > P2 > P3 > P4 strict mutual exclusion and single-card multi-pending queue', () => {
  const openGate: DecisionGate = {
    gateId: 'gate-58',
    matterId: 'matter-58',
    workspaceId: 'ws-1',
    version: 1,
    expectedMatterVersion: 3,
    status: 'open',
    createdAt: '2026-12-18T02:00:00.000Z',
    updatedAt: '2026-12-18T02:00:00.000Z',
    contextMd: '自动重试已达上限',
    questions: [{
      questionId: 'q1',
      prompt: '是否保持单焦点槽方案并跳过旧卡片？',
      allowFreeText: true,
      options: [
        { id: 'opt-1', label: '保持单焦点槽（推荐）', recommended: true },
        { id: 'opt-2', label: '先只调整文案' },
      ],
    }],
  };

  // P1 decision gate suppresses dirty worktree and generic rerun/close actions
  const dirtyPresWithGate: MatterPresentationV1 = {
    phase: 'needs_user',
    tone: 'warn',
    badgeLabel: { zh: '待你拍板', en: 'Decision needed' },
    detailLine: { zh: '需要你确认下一步方向', en: 'Needs your decision' },
    attentionFlags: ['uncommitted_worktree_changes'],
    actions: [
      { actionId: 'a-rerun', kind: 'rerun_matter', label: { zh: '重新执行', en: 'Rerun' }, enabled: true, priority: 10 },
      { actionId: 'a-close', kind: 'close_matter', label: { zh: '标记已处理', en: 'Mark handled' }, enabled: true, priority: 20 },
    ],
  };
  const p1Gate = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({
      openGate,
      attention: { needsAttention: true, reason: 'paused' },
    }),
    presentation: dirtyPresWithGate,
    hasMainChatReply: true,
    attentionReasonLabel: '自动重试上限',
  }));
  assert.equal(p1Gate.priority, 'P1');
  assert.equal(p1Gate.kind, 'pending_queue');
  assert.equal(p1Gate.items.length, 1);
  assert.equal(p1Gate.items[0]?.kind, 'decision_gate');
  if (p1Gate.items[0]?.kind === 'decision_gate') {
    assert.equal(p1Gate.items[0].reasonTag, '自动重试上限');
  }

  // Multi-pending queue: direct approval + decision gate + effect_unknown coalesce into ONE P1 pending_queue card
  const reconcilePres: MatterPresentationV1 = {
    phase: 'effect_unknown',
    tone: 'warn',
    badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
    detailLine: { zh: '上次执行中途中断，需人工确认是否残留副作用。', en: 'Interrupted mid-run; reconcile side effects.' },
    attentionFlags: [],
    actions: [
      { actionId: 'a-rec', kind: 'reconcile_unknown', label: { zh: '核对执行效果', en: 'Reconcile effects' }, enabled: true, priority: 5 },
      { actionId: 'a-close', kind: 'close_matter', label: { zh: '核对并关闭', en: 'Reconcile & close' }, enabled: true, priority: 15 },
    ],
  };
  const multiQueue = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({
      openGate,
      attention: { needsAttention: true, reason: 'unknown_stop' },
    }),
    presentation: reconcilePres,
    directApprovals: [{
      cardId: 'appr-1',
      kind: 'tool_approval',
      content: '允许执行 git status',
      actions: [],
      refs: { sessionId: 'run-1' },
    }],
  }));
  assert.equal(multiQueue.priority, 'P1');
  assert.equal(multiQueue.kind, 'pending_queue');
  assert.deepEqual(multiQueue.items.map(i => i.kind), ['approval', 'decision_gate', 'reconcile']);
  const recItem = multiQueue.items[2];
  assert.equal(recItem?.kind, 'reconcile');
  if (recItem?.kind === 'reconcile') {
    assert.equal(recItem.unconfirmedStop, true);
    assert.equal(recItem.unconfirmedStopLabel, '未确认原进程停止');
    assert.equal(recItem.primaryAction?.kind, 'reconcile_unknown');
    assert.equal(recItem.secondaryAction?.kind, 'close_matter');
  }
});

test('selectMatterFocusSlot handles P2 running/parallel, P3 dirty/merge/failed, and P4 clean done/none', () => {
  // P2 single active run
  const runningPres: MatterPresentationV1 = {
    phase: 'running',
    tone: 'active',
    badgeLabel: { zh: '执行中', en: 'Running' },
    detailLine: { zh: '正在跑单测并校验样式契约', en: 'Running unit tests' },
    attentionFlags: [],
    durationMs: 32_000,
    actions: [],
  };
  const p2Single = focusSlot.selectMatterFocusSlot(makeBaseInput({
    runs: [makeRun({ sessionId: 'r-live', state: 'running', hostStatus: 'running' })],
    presentation: runningPres,
    durationLabel: '32s',
  }));
  assert.equal(p2Single.priority, 'P2');
  assert.equal(p2Single.kind, 'running');
  assert.equal(p2Single.isParallel, false);
  assert.equal(p2Single.canStop, true);
  assert.equal(p2Single.tag, '32s');

  // P2 parallel runs (>= 2 active distinct sessions)
  const p2Parallel = focusSlot.selectMatterFocusSlot(makeBaseInput({
    runs: [
      makeRun({ sessionId: 'r-a', state: 'running', hostStatus: 'running' }),
      makeRun({ sessionId: 'r-b', state: 'running', hostStatus: 'running' }),
      makeRun({ sessionId: 'r-c', state: 'settled', hostStatus: 'result_ready' }),
    ],
    presentation: runningPres,
  }));
  assert.equal(p2Parallel.priority, 'P2');
  assert.equal(p2Parallel.kind, 'running');
  assert.equal(p2Parallel.isParallel, true);
  assert.equal(p2Parallel.activeRunCount, 2);
  assert.equal(p2Parallel.doneRunCount, 1);
  assert.equal(p2Parallel.tag, '1 已完成 · 2 执行中');

  // P3 dirty worktree hides disabled merge_worktree and shows 提交后可合回 tag
  const dirtyPres: MatterPresentationV1 = {
    phase: 'needs_user',
    tone: 'warn',
    badgeLabel: { zh: '有未提交改动', en: 'Uncommitted changes' },
    detailLine: { zh: '工作树有 3 处未提交改动，提交后才可合回目标分支。', en: '3 uncommitted changes.' },
    attentionFlags: ['uncommitted_worktree_changes'],
    actions: [
      { actionId: 'a1', kind: 'inspect_dirty_worktree', label: { zh: '查看未提交差异', en: 'Inspect diff' }, enabled: true, priority: 10 },
      { actionId: 'a2', kind: 'merge_worktree', label: { zh: '合回分支', en: 'Merge branch' }, enabled: false, blockedReason: { zh: '未提交', en: 'Dirty' }, priority: 15 },
      { actionId: 'a3', kind: 'ask_worker_commit', label: { zh: '让 Worker 补提交', en: 'Ask worker to commit' }, enabled: true, priority: 20 },
      { actionId: 'a4', kind: 'discard_worktree', label: { zh: '丢弃工作树', en: 'Discard worktree' }, enabled: true, priority: 30 },
    ],
  };
  const p3Dirty = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({
      worktreeFacts: {
        baseCommit: '1d1fd49c',
        headCommit: '1d1fd49c',
        dirtyCount: 2,
        untrackedCount: 1,
        aheadCommits: 0,
        unfinishedGitOp: null,
        changedFiles: ['a.ts', 'b.ts', 'c.ts'],
        diffStat: { files: 3, insertions: 12, deletions: 2 },
      },
    }),
    presentation: dirtyPres,
  }));
  assert.equal(p3Dirty.priority, 'P3');
  assert.equal(p3Dirty.kind, 'dirty_worktree');
  assert.equal(p3Dirty.dirtyCount, 3);
  assert.equal(p3Dirty.tag, '提交后可合回');
  assert.equal(p3Dirty.primaryAction?.kind, 'inspect_dirty_worktree');
  assert.equal(p3Dirty.secondaryAction?.kind, 'ask_worker_commit');
  assert.equal(p3Dirty.discardAction?.kind, 'discard_worktree');

  // P3 clean merge ready
  const mergePres: MatterPresentationV1 = {
    phase: 'needs_user',
    tone: 'good',
    badgeLabel: { zh: '待合回分支', en: 'Ready to merge' },
    detailLine: { zh: '2 笔提交已通过校验', en: '2 commits verified' },
    attentionFlags: [],
    actions: [
      { actionId: 'm1', kind: 'merge_worktree', label: { zh: '合回分支', en: 'Merge branch' }, enabled: true, priority: 10 },
      { actionId: 'm2', kind: 'discard_worktree', label: { zh: '丢弃工作树', en: 'Discard worktree' }, enabled: true, priority: 30 },
    ],
  };
  const p3Merge = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({
      worktreeFacts: {
        baseCommit: '1d1fd49c',
        headCommit: 'abcdef01',
        dirtyCount: 0,
        untrackedCount: 0,
        aheadCommits: 2,
        unfinishedGitOp: null,
        changedFiles: [],
        diffStat: { files: 0, insertions: 0, deletions: 0 },
      },
    }),
    presentation: mergePres,
  }));
  assert.equal(p3Merge.priority, 'P3');
  assert.equal(p3Merge.kind, 'merge_ready');
  assert.equal(p3Merge.aheadCommits, 2);
  assert.equal(p3Merge.primaryAction?.kind, 'merge_worktree');

  // P4 clean done WITH main-chat reply -> slim settled_strip
  const donePres: MatterPresentationV1 = {
    phase: 'done',
    tone: 'good',
    badgeLabel: { zh: '已完成', en: 'Done' },
    attentionFlags: [],
    actions: [],
  };
  const p4Strip = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({ status: 'delivered' }),
    presentation: donePres,
    hasMainChatReply: true,
  }));
  assert.equal(p4Strip.priority, 'P4');
  assert.equal(p4Strip.kind, 'settled_strip');
  assert.equal(p4Strip.jumpToMainChat, true);

  // P4 clean done WITHOUT main-chat reply -> none (zero card, report directly at top!)
  const p4None = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({ status: 'delivered' }),
    presentation: donePres,
    hasMainChatReply: false,
  }));
  assert.equal(p4None.priority, 'P4');
  assert.equal(p4None.kind, 'none');
});

test('selectMatterTabs and selectDefaultMatterTab hide empty tabs, route smart defaults, and deduplicate wide mode', () => {
  const reportArtifact = {
    kind: 'report' as const,
    relativePath: 'report.md',
    sha256: 'sha',
    bytes: 512,
    version: 1,
    createdAt: '2026-12-18T02:00:00.000Z',
  };

  // Serial 3 historical runs (#1/#2/#3) do NOT expose `runs` tab
  const serialRuns = [
    makeRun({ sessionId: 'r3', state: 'settled' }),
    makeRun({ sessionId: 'r2', state: 'settled' }),
    makeRun({ sessionId: 'r1', state: 'settled' }),
  ];
  const serialMatter = makeMatter({ latestReportArtifact: reportArtifact });
  const narrowSerialTabs = focusSlot.selectMatterTabs({
    matter: serialMatter,
    runs: serialRuns,
    timelineCount: 4,
    isWide: false,
    isZh: true,
  });
  assert.deepEqual(narrowSerialTabs.map(t => t.id), ['report', 'timeline', 'details']);
  assert.equal(
    focusSlot.selectDefaultMatterTab({ tabs: narrowSerialTabs, matter: serialMatter, runs: serialRuns }),
    'report',
  );

  // Wide mode omits `details` from left tabbar so it never duplicates the sticky right column
  const wideSerialTabs = focusSlot.selectMatterTabs({
    matter: serialMatter,
    runs: serialRuns,
    timelineCount: 4,
    isWide: true,
    isZh: true,
  });
  assert.deepEqual(wideSerialTabs.map(t => t.id), ['report', 'timeline']);

  // Parallel >= 2 active runs exposes `runs` in narrow mode (default) and hides both `runs` and `details` in wide mode
  const parallelRuns = [
    makeRun({ sessionId: 'r-p1', state: 'running', hostStatus: 'running' }),
    makeRun({ sessionId: 'r-p2', state: 'running', hostStatus: 'running' }),
  ];
  const narrowParallelTabs = focusSlot.selectMatterTabs({
    matter: serialMatter,
    runs: parallelRuns,
    timelineCount: 2,
    isWide: false,
    isZh: true,
  });
  assert.deepEqual(narrowParallelTabs.map(t => t.id), ['runs', 'report', 'timeline', 'details']);
  assert.equal(
    focusSlot.selectDefaultMatterTab({ tabs: narrowParallelTabs, matter: serialMatter, runs: parallelRuns }),
    'runs',
  );
  const wideParallelTabs = focusSlot.selectMatterTabs({
    matter: serialMatter,
    runs: parallelRuns,
    timelineCount: 2,
    isWide: true,
    isZh: true,
  });
  assert.deepEqual(wideParallelTabs.map(t => t.id), ['report', 'timeline']);

  // Dirty worktree defaults to `diff`
  const dirtyMatter = makeMatter({
    latestReportArtifact: reportArtifact,
    worktreeFacts: {
      baseCommit: '1d1fd49c',
      headCommit: '1d1fd49c',
      dirtyCount: 2,
      untrackedCount: 0,
      aheadCommits: 0,
      unfinishedGitOp: null,
      changedFiles: ['a.ts', 'b.ts'],
      diffStat: { files: 2, insertions: 8, deletions: 1 },
    },
  });
  const dirtyTabs = focusSlot.selectMatterTabs({
    matter: dirtyMatter,
    runs: [makeRun()],
    timelineCount: 2,
    isWide: false,
    isZh: true,
  });
  assert.deepEqual(dirtyTabs.map(t => t.id), ['report', 'diff', 'timeline', 'details']);
  assert.equal(
    focusSlot.selectDefaultMatterTab({ tabs: dirtyTabs, matter: dirtyMatter, runs: [makeRun()] }),
    'diff',
  );

  // Legacy no-spec & no-report hides empty tabs and defaults directly to timeline; legacy `spec` maps to `details`
  const legacyMatter = makeMatter({ legacyCompat: true, specArtifact: undefined, latestReportArtifact: undefined });
  const legacyTabs = focusSlot.selectMatterTabs({
    matter: legacyMatter,
    runs: [],
    timelineCount: 3,
    isWide: false,
    isZh: true,
  });
  assert.deepEqual(legacyTabs.map(t => t.id), ['timeline', 'details']);
  assert.equal(
    focusSlot.selectDefaultMatterTab({ tabs: legacyTabs, matter: legacyMatter, runs: [] }),
    'timeline',
  );
  assert.equal(
    focusSlot.selectDefaultMatterTab({ requested: 'spec', tabs: legacyTabs, matter: legacyMatter, runs: [] }),
    'details',
  );
});

test('formatDeliveryContractLabel, formatAttentionFlagCopy, and formatEvidenceSummaryText never leak raw internal enums', () => {
  for (const contract of ['conditional_fix', 'code_patch', 'research_report', 'verification_only']) {
    const zhLabel = focusSlot.formatDeliveryContractLabel(contract, 'git_worktree', true);
    const enLabel = focusSlot.formatDeliveryContractLabel(contract, 'git_worktree', false);
    assert.ok(zhLabel && !RAW_INTERNAL_ENUMS.test(zhLabel), `zh contract leaked: ${zhLabel}`);
    assert.ok(enLabel && !RAW_INTERNAL_ENUMS.test(enLabel), `en contract leaked: ${enLabel}`);
  }
  assert.equal(focusSlot.formatDeliveryContractLabel('code_patch', 'in_place', true), '原地目录（非 Git）');
  for (const flag of ['zero_tool_execution', 'partial_execution_with_denials', 'uncommitted_worktree_changes', 'report_truncated'] as const) {
    assert.ok(!RAW_INTERNAL_ENUMS.test(focusSlot.formatAttentionFlagCopy(flag, true)));
    assert.ok(!RAW_INTERNAL_ENUMS.test(focusSlot.formatAttentionFlagCopy(flag, false)));
  }
  assert.equal(
    focusSlot.formatEvidenceSummaryText({
      evidenceCaptured: true,
      toolCallCount: 5,
      deniedToolCount: 1,
      failedToolCount: 0,
      touchedPathCount: 2,
      commandSamples: [],
    }, true),
    '5 次工具调用 · 1 项被拒',
  );
});

test('MatterDetailView SSR validates all 6 Frost v2 scenes: single primary CTA, zero Finalization/AttentionStrip, collapsed footer, wide dedup', () => {
  const { MatterDetailView } = loadMatterComponent(join(rendererSrc, 'project-agent/matter/MatterDetailView.tsx')) as {
    MatterDetailView: React.ComponentType<Record<string, unknown>>;
  };
  const { createI18n } = require('@peer-agent/i18n');
  const i18n = createI18n('zh-CN');

  const renderScene = (opts: {
    matter: Matter;
    runs?: MatterRun[];
    wide?: boolean;
    dossier?: 'report' | 'diff' | 'timeline' | 'details' | 'runs';
  }) => renderToStaticMarkup(React.createElement(MatterDetailView, {
    workspaceId: 'ws-1',
    matterId: opts.matter.matterId,
    hidden: false,
    wide: opts.wide,
    dossier: opts.dossier,
    isZh: true,
    botName: '大皮',
    i18n,
    workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
    onRun: () => {},
    onEvidence: () => {},
    onOrigin: () => {},
    read: {
      value: {
        matter: opts.matter,
        activities: [
          { activityId: 'a1', seq: 1, kind: 'created', actorKind: 'user', body: '创建任务书', payload: {}, createdAt: '2026-12-18T01:00:00.000Z' },
        ],
        runs: opts.runs ?? [makeRun()],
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

  const countPrimaryCtas = (html: string) => (html.match(/class="matter-btn-primary"/g) ?? []).length;

  // S1 · #58 Decision needed
  const s1Html = renderScene({
    matter: makeMatter({
      number: 58,
      needsYou: true,
      latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'a', bytes: 800, version: 1, createdAt: '2026-12-18T02:00:00.000Z' },
      openGate: {
        gateId: 'g-58',
        matterId: 'matter-58',
        workspaceId: 'ws-1',
        version: 1,
        expectedMatterVersion: 3,
        status: 'open',
        createdAt: '2026-12-18T02:00:00.000Z',
        updatedAt: '2026-12-18T02:00:00.000Z',
        contextMd: '自动重试上限已触发',
        questions: [{
          questionId: 'q1',
          prompt: '如何处理当前受阻分支？',
          allowFreeText: true,
          options: [
            { id: 'o1', label: '在现有工作树补丁修复', recommended: true },
            { id: 'o2', label: '暂停并保留现状' },
          ],
        }],
      },
      presentation: {
        phase: 'needs_user',
        tone: 'warn',
        badgeLabel: { zh: '待你拍板', en: 'Decision needed' },
        durationMs: 145_000,
        attentionFlags: [],
        actions: [
          { actionId: 'rerun', kind: 'rerun_matter', label: { zh: '重新执行', en: 'Rerun' }, enabled: true, priority: 10 },
        ],
      },
    }),
    runs: [makeRun({
      finalizationState: {
        kind: 'completed',
        sessionId: 'run-1',
        followUpEpoch: 0,
        resultRevision: 'rev-1',
        outboxId: 1,
        manualRetries: 0,
        replyMessageId: 'msg-58',
        summary: '旧收尾摘要',
        completedAt: '2026-12-18T02:00:00.000Z',
      },
    })],
  });
  assert.match(s1Html, /data-priority="P1"[^>]*data-slot-kind="decision_gate"/);
  assert.doesNotMatch(s1Html, /重新执行|主机器人已完成收尾|matter-finalization|完成标准/);
  assert.match(s1Html, /data-dossier-tab="report"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="report"/);
  assert.match(s1Html, /data-note-expanded="false"/);
  assert.ok(countPrimaryCtas(s1Html) <= 1);
  assert.doesNotMatch(s1Html.replace(/data-[a-z-]+="[^"]*"/g, ''), RAW_INTERNAL_ENUMS);

  // S2 · #60 Dirty worktree (zero disabled merge button, diff tab active)
  const s2Html = renderScene({
    matter: makeMatter({
      number: 60,
      worktreeFacts: {
        baseCommit: '1d1fd49c',
        headCommit: '1d1fd49c',
        dirtyCount: 2,
        untrackedCount: 1,
        aheadCommits: 0,
        unfinishedGitOp: null,
        changedFiles: ['src/a.ts', 'src/b.ts', 'src/c.ts'],
        diffStat: { files: 3, insertions: 12, deletions: 2 },
      },
      presentation: {
        phase: 'needs_user',
        tone: 'warn',
        badgeLabel: { zh: '有未提交改动', en: 'Uncommitted changes' },
        detailLine: { zh: '工作树有 3 处未提交改动，暂不能合回目标分支。', en: '3 uncommitted changes.' },
        attentionFlags: ['uncommitted_worktree_changes'],
        actions: [
          { actionId: 'i1', kind: 'inspect_dirty_worktree', label: { zh: '查看未提交差异', en: 'Inspect diff' }, enabled: true, priority: 10 },
          { actionId: 'm1', kind: 'merge_worktree', label: { zh: '合回分支', en: 'Merge branch' }, enabled: false, blockedReason: { zh: '未提交', en: 'Dirty' }, priority: 15 },
          { actionId: 'c1', kind: 'ask_worker_commit', label: { zh: '让 Worker 补提交', en: 'Ask worker to commit' }, enabled: true, priority: 20 },
          { actionId: 'd1', kind: 'discard_worktree', label: { zh: '丢弃工作树', en: 'Discard worktree' }, enabled: true, priority: 30 },
        ],
      },
    }),
  });
  assert.match(s2Html, /data-priority="P3"[^>]*data-slot-kind="dirty_worktree"/);
  assert.match(s2Html, /提交后可合回/);
  assert.doesNotMatch(s2Html, /data-presentation-action="merge_worktree"|合回分支/);
  assert.match(s2Html, /data-dossier-tab="diff"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="diff"/);
  assert.equal(countPrimaryCtas(s2Html), 1);

  // S3 · #59 Clean done (slim settled strip, zero solid primary button, report tab active)
  const s3Html = renderScene({
    matter: makeMatter({
      number: 59,
      status: 'delivered',
      latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'b', bytes: 1024, version: 1, createdAt: '2026-12-18T02:00:00.000Z' },
      presentation: {
        phase: 'done',
        tone: 'good',
        badgeLabel: { zh: '已完成', en: 'Done' },
        durationMs: 65_000,
        attentionFlags: [],
        actions: [],
      },
    }),
    runs: [makeRun({
      finalizationState: {
        kind: 'completed',
        sessionId: 'run-1',
        followUpEpoch: 0,
        resultRevision: 'rev-1',
        outboxId: 2,
        manualRetries: 0,
        replyMessageId: 'msg-59',
        summary: '已完成汇报',
        completedAt: '2026-12-18T02:00:00.000Z',
      },
    })],
  });
  assert.match(s3Html, /data-priority="P4"[^>]*data-slot-kind="settled_strip"/);
  assert.match(s3Html, /已完成并在主聊汇报结论/);
  assert.match(s3Html, /定位主聊/);
  assert.equal(countPrimaryCtas(s3Html), 0);
  assert.doesNotMatch(s3Html, /matter-finalization|主机器人已完成收尾/);
  assert.match(s3Html, /data-dossier-tab="report"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="report"/);

  // S4 · #12 Reconcile (single merged card, zero separate attention strip, single detailLine)
  const detailText = '执行中途失联，已保留崩溃前 4 条命令记录，请核对后决定是否关闭。';
  const s4Html = renderScene({
    matter: makeMatter({
      number: 12,
      attention: { needsAttention: true, reason: 'unknown_stop' },
      presentation: {
        phase: 'effect_unknown',
        tone: 'warn',
        badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
        detailLine: { zh: detailText, en: 'Disconnected mid-run.' },
        attentionFlags: [],
        actions: [
          { actionId: 'r1', kind: 'reconcile_unknown', label: { zh: '核对执行效果', en: 'Reconcile effects' }, enabled: true, priority: 5 },
          { actionId: 'r2', kind: 'close_matter', label: { zh: '核对并关闭', en: 'Reconcile & close' }, enabled: true, priority: 15 },
        ],
      },
    }),
  });
  assert.match(s4Html, /data-priority="P1"[^>]*data-slot-kind="reconcile"/);
  assert.match(s4Html, /未确认原进程停止/);
  assert.doesNotMatch(s4Html, /matter-attention-strip|尚未确认执行者已停止/);
  const s4VisibleText = s4Html.replace(/<[^>]+>/g, ' ');
  assert.equal(s4VisibleText.split(detailText).length - 1, 1, 'detailLine must appear strictly once in visible text');
  assert.equal(countPrimaryCtas(s4Html), 1);

  // S5 · #11 Legacy no-spec & no-report
  const s5Matter = makeMatter({
    number: 11,
    legacyCompat: true,
    specArtifact: undefined,
    latestReportArtifact: undefined,
    latestDiffArtifact: undefined,
    presentation: {
      phase: 'done',
      tone: 'neutral',
      badgeLabel: { zh: '已汇报 · 无新增提交', en: 'Reported' },
      attentionFlags: [],
      actions: [],
    },
  });
  const s5Html = renderScene({ matter: s5Matter, runs: [] });
  assert.doesNotMatch(s5Html, /data-dossier-tab="report"|data-dossier-tab="diff"|data-dossier-tab="spec"/);
  assert.match(s5Html, /data-dossier-tab="timeline"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-dossier-tab="timeline"/);
  assert.doesNotMatch(s5Html, /MATTER_UNAVAILABLE|制品不可用/);
  const s5DetailsHtml = renderScene({ matter: s5Matter, runs: [], dossier: 'details' });
  assert.match(s5DetailsHtml, /完成标准/);
  assert.match(s5DetailsHtml, /运行信息与外链/);

  // S6 · Wide 2-column reading mode deduplicates Details tab
  const s6Html = renderScene({
    matter: makeMatter({
      number: 58,
      latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'c', bytes: 900, version: 1, createdAt: '2026-12-18T02:00:00.000Z' },
    }),
    wide: true,
  });
  assert.match(s6Html, /class="matter-detail-body is-wide"/);
  assert.match(s6Html, /class="matter-v2-wide-main"/);
  assert.match(s6Html, /class="matter-v2-wide-side"/);
  assert.doesNotMatch(s6Html, /data-dossier-tab="details"/, 'wide mode hides Details tab from left column to avoid duplication');
  assert.match(s6Html, /data-matter-details="true"/, 'wide mode renders Details panel in sticky right column');
});

test('settled Matter with open breaker gate + zero_tool_execution selects P1 decision_gate, renders clean copy, and transitions to P2 resuming after answer', () => {
  const breakerGate: DecisionGate = {
    gateId: 'gate-breaker-3',
    matterId: 'matter-3',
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
  };

  const settledWithGatePres: MatterPresentationV1 = {
    phase: 'needs_user',
    tone: 'warn',
    badgeLabel: { zh: '需要你', en: 'Needs you' },
    detailLine: { zh: '等待你拍板确认', en: 'Waiting for your decision' },
    attentionFlags: ['zero_tool_execution'],
    actions: [
      { actionId: 'decision_gate-gate-breaker-3', kind: 'answer_gate', label: { zh: '立即处理', en: 'Respond' }, enabled: true, priority: 1 },
      { actionId: 'open_detail-matter-3', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 50 },
    ],
  };

  const matter = makeMatter({
    matterId: 'matter-3',
    number: 3,
    status: 'waiting',
    needsYou: true,
    openGate: breakerGate,
    waiting: { reason: 'autonomous_chain_limit', source: { kind: 'user_decision', ref: 'gate-breaker-3' } },
    presentation: settledWithGatePres,
  });
  const settledRuns = [makeRun({ state: 'settled', hostStatus: 'result_ready' })];

  const slot = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter,
    runs: settledRuns,
    presentation: settledWithGatePres,
  }));
  assert.equal(slot.priority, 'P1');
  assert.equal(slot.kind, 'pending_queue');
  assert.equal(slot.items.length, 1);
  assert.equal(slot.items[0]?.kind, 'decision_gate');
  if (slot.items[0]?.kind === 'decision_gate') {
    assert.equal(slot.items[0].gate.gateId, 'gate-breaker-3');
  }

  // After answering the breaker gate, presentation flips to phase='running' ("推进中") -> P2 running!
  const resumingPres: MatterPresentationV1 = {
    phase: 'running',
    tone: 'active',
    badgeLabel: { zh: '推进中', en: 'Resuming' },
    detailLine: { zh: '已收到拍板回复，正在唤醒继续执行', en: 'Decision recorded; resuming execution' },
    attentionFlags: ['zero_tool_execution'],
    actions: [
      { actionId: 'open_detail-matter-3', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 50 },
    ],
  };
  const resumingSlot = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: makeMatter({
      matterId: 'matter-3',
      number: 3,
      status: 'waiting',
      needsYou: false,
      openGate: undefined,
      lastGate: { ...breakerGate, status: 'answered' },
      presentation: resumingPres,
    }),
    runs: settledRuns,
    presentation: resumingPres,
  }));
  assert.equal(resumingSlot.priority, 'P2');
  assert.equal(resumingSlot.kind, 'running');
  assert.equal(resumingSlot.title, '推进中');

  // Rendered MatterFocusSlot for legacy sentinel contextMd='autonomous_chain_limit' never leaks raw English enum!
  const { createI18n } = require('@peer-agent/i18n');
  const { MatterFocusSlot } = loadMatterComponent(join(rendererSrc, 'project-agent/matter/MatterFocusSlot.tsx')) as {
    MatterFocusSlot: React.ComponentType<Record<string, unknown>>;
  };
  const legacyGateSlot = focusSlot.selectMatterFocusSlot(makeBaseInput({
    matter: {
      ...matter,
      openGate: { ...breakerGate, contextMd: 'autonomous_chain_limit' },
    },
    runs: settledRuns,
    presentation: settledWithGatePres,
  }));
  const html = renderToStaticMarkup(React.createElement(MatterFocusSlot, {
    workspaceId: 'ws-1',
    matter: { ...matter, openGate: { ...breakerGate, contextMd: 'autonomous_chain_limit' } },
    slot: legacyGateSlot,
    isZh: true,
    i18n: createI18n('zh-CN'),
    workIndex: { byId: new Map(), groups: [], total: 0, running: 0, attention: 0 },
    busy: false,
    onAction: () => {},
    onOpenRun: () => {},
    onStop: () => {},
    onCancel: () => {},
    onConfirm: () => {},
    onReopen: () => {},
    onJumpMainChat: () => {},
    onRevise: () => {},
  }));
  assert.match(html, /decision-gate-card/);
  assert.match(html, /自主推进已达宿主安全上限/);
  assert.doesNotMatch(html, RAW_INTERNAL_ENUMS);
});
