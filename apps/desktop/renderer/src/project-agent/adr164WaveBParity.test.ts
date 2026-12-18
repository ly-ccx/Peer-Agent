import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { createRequire } from 'node:module';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import React, { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import * as protocol from '@peer-agent/protocol';
import type {
  Matter,
  MatterPresentationV1,
  MatterProjectionV2,
  MatterSummary,
  ReadProjectionV1Response,
} from '@peer-agent/protocol';
import * as anchoring from './state/projectionAnchoring.ts';
import * as taskExecutionDuration from './state/taskExecutionDuration.ts';
import * as quietFeedGrouping from './state/quietFeedGrouping.ts';
import * as matterDisplayState from './state/matterDisplayState.ts';
import * as drawerState from './state/drawerState.ts';
import * as workerStatusMod from './state/workerStatus.ts';
import * as botWorkPanelState from './state/botWorkPanelState.ts';
import * as verdictStripMod from './task-workspace/verdictStrip.ts';
import * as failurePresMod from './state/matterFailurePresentation.ts';
import * as attentionStore from './state/projectionAttentionStore.ts';
import * as runtimeBrandCatalog from './runtimeBrandCatalog.ts';
import * as focusSlot from './matter/focusSlot.ts';

const require = createRequire(import.meta.url);
const rootDir = resolve(dirname(new URL(import.meta.url).pathname));
const zh = createI18n('zh-CN');
const en = createI18n('en-US');

const icons = {
  PeerIcon: ({ name }: { name: string }) => createElement('svg', { 'data-icon': name }),
  CraftedObjectIcon: ({ kind }: { kind: string }) => createElement('svg', { 'data-crafted-kind': kind }),
};

function transpileLoad(relPath: string, modules: Record<string, unknown>) {
  const fullPath = join(rootDir, relPath);
  const code = ts.transpileModule(readFileSync(fullPath, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
    fileName: fullPath,
  }).outputText;
  const exports: Record<string, unknown> = {};
  runInNewContext(code, {
    exports,
    require(id: string) {
      if (Object.hasOwn(modules, id)) return modules[id];
      if (id.endsWith('.css')) return {};
      if (id === 'react') return React;
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === '@peer-agent/protocol') return protocol;
      return require(id);
    },
    window: { clearTimeout() {}, setTimeout: () => 1, dispatchEvent() {} },
    CustomEvent: class { type: string; init?: unknown; constructor(type: string, init?: unknown) { this.type = type; this.init = init; } },
    crypto: globalThis.crypto,
    URL: globalThis.URL,
    Intl: globalThis.Intl,
  }, { filename: fullPath });
  return exports;
}

const FIVE_CANONICAL_STATES: ReadonlyArray<{
  readonly name: string;
  readonly presentation: MatterPresentationV1;
  readonly expectedTone: MatterPresentationV1['tone'];
  readonly expectedBadgeZh: string;
  readonly expectedDuration: string | null;
}> = [
  {
    name: '0 commit worktree report',
    presentation: {
      phase: 'done',
      tone: 'neutral',
      badgeLabel: { zh: '已汇报 · 无新增提交', en: 'Reported · No new commits' },
      detailLine: { zh: '工作树无新增提交', en: 'No new commits in worktree' },
      attentionFlags: [],
      durationMs: 42_000,
      actions: [
        { actionId: 'open-58', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 40 },
        { actionId: 'close-58', kind: 'close_matter', label: { zh: '关闭任务书', en: 'Close matter' }, enabled: true, priority: 60 },
      ],
    },
    expectedTone: 'neutral',
    expectedBadgeZh: '已汇报 · 无新增提交',
    expectedDuration: '42s',
  },
  {
    name: 'dirty worktree uncommitted changes',
    presentation: {
      phase: 'needs_user',
      tone: 'warn',
      badgeLabel: { zh: '有未提交改动', en: 'Uncommitted changes' },
      detailLine: { zh: '工作树有 2 处未提交改动，暂不能合回', en: 'Worktree has 2 uncommitted changes; cannot merge yet' },
      attentionFlags: ['uncommitted_worktree_changes'],
      durationMs: 125_000,
      actions: [
        { actionId: 'inspect-59', kind: 'inspect_dirty_worktree', label: { zh: '查看未提交差异', en: 'Inspect uncommitted diff' }, enabled: true, priority: 10 },
        { actionId: 'commit-59', kind: 'ask_worker_commit', label: { zh: '让 Worker 补提交', en: 'Ask worker to commit' }, enabled: true, priority: 20 },
        { actionId: 'discard-59', kind: 'discard_worktree', label: { zh: '丢弃工作树', en: 'Discard worktree' }, enabled: true, priority: 30 },
        {
          actionId: 'merge-59',
          kind: 'merge_worktree',
          label: { zh: '合回分支', en: 'Merge branch' },
          enabled: false,
          blockedReason: { zh: '工作树有 2 处未提交改动，暂不能合回', en: 'Worktree has 2 uncommitted changes; cannot merge yet' },
          priority: 15,
        },
      ],
    },
    expectedTone: 'warn',
    expectedBadgeZh: '有未提交改动',
    expectedDuration: '2m 05s',
  },
  {
    name: 'partial execution with denials',
    presentation: {
      phase: 'done',
      tone: 'warn',
      badgeLabel: { zh: '部分已执行', en: 'Partially executed' },
      detailLine: { zh: '已执行 3 项，1 项审批被拒', en: 'Executed 3 items, 1 approval denied' },
      attentionFlags: ['partial_execution_with_denials'],
      durationMs: 18_500,
      actions: [
        { actionId: 'open-60', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 40 },
      ],
    },
    expectedTone: 'warn',
    expectedBadgeZh: '部分已执行',
    expectedDuration: '18s',
  },
  {
    name: 'crash effect_unknown',
    presentation: {
      phase: 'effect_unknown',
      tone: 'warn',
      badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
      detailLine: { zh: '执行中途失联，已保留崩溃前 4 条命令记录', en: 'Disconnected mid-run; preserved 4 command records before crash' },
      attentionFlags: [],
      actions: [
        { actionId: 'rec-61', kind: 'reconcile_unknown', label: { zh: '核对对账', en: 'Reconcile' }, enabled: true, priority: 10 },
      ],
    },
    expectedTone: 'warn',
    expectedBadgeZh: '待对账',
    expectedDuration: null,
  },
  {
    name: 'L3 error stub rejected failed',
    presentation: {
      phase: 'failed',
      tone: 'danger',
      badgeLabel: { zh: '执行失败', en: 'Failed' },
      detailLine: { zh: '上游模型服务限流（HTTP 429），已拦截异常输出', en: 'Upstream rate limit (HTTP 429); blocked invalid output' },
      attentionFlags: [],
      durationMs: 400,
      actions: [
        { actionId: 'rerun-62', kind: 'rerun_matter', label: { zh: '重新执行', en: 'Rerun' }, enabled: true, priority: 20 },
      ],
    },
    expectedTone: 'danger',
    expectedBadgeZh: '执行失败',
    expectedDuration: '<1s',
  },
];

test('E02-v2 static invariants: projectionStatusLabel deleted, zero bare <p>{summary}</p>, unified formatDuration, zero dual Receipt/Finalization fork', () => {
  assert.equal('projectionStatusLabel' in anchoring, false);
  assert.equal('selectBottomReceipts' in anchoring, false);

  const surfacesSrc = readFileSync(join(rootDir, 'conversation/ProjectionSurfaces.tsx'), 'utf8');
  assert.doesNotMatch(surfacesSrc, /<p>\{[^}]*summary[^}]*\}<\/p>/);
  assert.match(surfacesSrc, /<MarkdownMessage\s+content=\{summary\}/);
  assert.doesNotMatch(surfacesSrc, /f\.durationMs\}\s*ms/);
  assert.doesNotMatch(surfacesSrc, /已汇报的事件/);

  const detailSrc = readFileSync(join(rootDir, 'matter/MatterDetailView.tsx'), 'utf8');
  assert.doesNotMatch(detailSrc, /projectionStatusLabel/);
  assert.doesNotMatch(detailSrc, /<Receipt\b/);
  assert.doesNotMatch(detailSrc, /<Finalization\b/);
  assert.doesNotMatch(detailSrc, /<p>\{[^}]*summary[^}]*\}<\/p>/);

  const finalizationSrc = readFileSync(join(rootDir, 'matter/Finalization.tsx'), 'utf8');
  assert.doesNotMatch(finalizationSrc, /Math\.floor\([^)]*\/\s*1000\)\}s/);
  assert.match(finalizationSrc, /formatDuration\(/);
  assert.match(finalizationSrc, /<MarkdownMessage\s+content=\{state\.summary\}/);

  const quietSrc = readFileSync(join(rootDir, 'state/quietFeedGrouping.ts'), 'utf8');
  assert.match(quietSrc, /formatDuration\(/);
  assert.equal(quietFeedGrouping.quietDuration(0, zh), zh.t('projectAgent.quiet.handled'));
  assert.equal(quietFeedGrouping.quietDuration(125_000, zh), zh.t('projectAgent.quiet.worked', { time: '2m 05s' }));
});

test('E02-v2 5 canonical states produce 100% consistent badgeLabel, tone, and duration across S2, S4, S5, S6, S7, S9, and thin translators', () => {
  const executorIcon = transpileLoad('ExecutorIcon.tsx', {
    './runtimeBrandCatalog': runtimeBrandCatalog,
    './styles/runtime-brand-icon.css': {},
  });
  const { BotWorkSessionRow } = transpileLoad('conversation/BotWorkSessionRow.tsx', {
    '../ExecutorIcon': executorIcon,
    '../../ui/icons': icons,
    '../state/drawerState': drawerState,
    '../state/matterDisplayState': matterDisplayState,
    '../state/taskExecutionDuration': taskExecutionDuration,
    '../matter/collaboration': { canQuickCancelMatter: () => false },
    '../state/botWorkPanelState': botWorkPanelState,
  }) as typeof import('./conversation/BotWorkSessionRow');
  const { ReplyTaskReferences } = transpileLoad('conversation/ReplyTaskReferences.tsx', {
    '../../app/state/visibleClock': { subscribeVisibleClock: () => () => {} },
    '../../ui/icons': icons,
    '../ExecutorIcon': executorIcon,
    '../state/taskExecutionDuration': taskExecutionDuration,
    '../state/workerStatus': workerStatusMod,
    '../state/useBotProjection': { useProjection: () => undefined },
  }) as typeof import('./conversation/ReplyTaskReferences');
  const { BotSidebarTasks } = transpileLoad('BotSidebarTasks.tsx', {
    './ExecutorIcon': executorIcon,
    './state/botListState': { formatBotListTime: () => '' },
    './state/sidebarSubtasks': { sidebarSubtaskOwner: () => 'Peer' },
    './state/workerStatus': workerStatusMod,
    './TaskExecutionDuration': {
      TaskExecutionDuration: ({ timing, i18n }: { timing: taskExecutionDuration.TaskExecutionTiming; i18n: typeof zh }) => {
        const label = taskExecutionDuration.taskExecutionLabel(timing, 'sidebar', 0, i18n);
        return label ? createElement('span', { className: 'bot-sidebar-task-duration' }, label) : null;
      },
    },
  }) as typeof import('./BotSidebarTasks');

  for (const scenario of FIVE_CANONICAL_STATES) {
    const pres = scenario.presentation;
    const expectedLabel = scenario.expectedBadgeZh;
    const expectedDur = scenario.expectedDuration;

    // 1. Thin translators agree 100%
    const session = drawerState.readDrawerSession({
      sessionId: `sess-${scenario.name}`,
      matterId: `m-${scenario.name}`,
      title: scenario.name,
      status: 'verification_failed', // deliberately conflicting legacy field!
      spawnedAt: '2026-12-17T00:00:00Z',
      presentation: pres,
    })!;
    assert.equal(drawerState.formatDrawerSessionStatus(session, zh), expectedLabel, `drawerState: ${scenario.name}`);
    assert.equal(workerStatusMod.workerStatus(session, zh).text, expectedLabel, `workerStatus: ${scenario.name}`);
    assert.equal(
      verdictStripMod.verdictStrip({ sessionId: session.sessionId, outcome: 'failed', workerModel: 'm', verifierModel: 'v', sameSource: false, checks: [], reviewAttempts: [], outputs: [] }, true, pres).label,
      expectedLabel,
      `verdictStrip: ${scenario.name}`,
    );
    const mdPres = matterDisplayState.matterPresentation({
      status: 'in_progress',
      latestRunHostStatus: 'verification_failed', // deliberately conflicting legacy field!
      presentation: pres,
    });
    assert.equal(matterDisplayState.resolvePresentationText(mdPres, zh), expectedLabel, `matterDisplayState: ${scenario.name}`);
    assert.equal(mdPres.tone, scenario.expectedTone, `matterDisplayState tone: ${scenario.name}`);

    if (pres.phase === 'failed' || pres.phase === 'effect_unknown' || pres.phase === 'needs_user') {
      assert.equal(
        failurePresMod.matterFailureCopy(zh, undefined, undefined, 'detail', pres).title,
        expectedLabel,
        `matterFailurePresentation: ${scenario.name}`,
      );
    }

    // 2. S2 ReplyTaskReferences renders exact badgeLabel & unified duration even with verificationReceipt
    const s2Html = renderToStaticMarkup(createElement(ReplyTaskReferences, {
      rows: [{ id: session.sessionId, session, status: 'verification_failed', verificationReceipt: { matterId: 'm', number: 1, title: 'x', sessionId: session.sessionId, followUpEpoch: 1, resultRevision: 'r1', summary: 'x' } } as never],
      i18n: zh,
      onOpen() {},
    }));
    assert.ok(s2Html.includes(expectedLabel), `S2 missing "${expectedLabel}": ${s2Html}`);
    if (expectedDur) {
      assert.ok(s2Html.includes(expectedDur.replace('<', '&lt;')), `S2 missing duration "${expectedDur}": ${s2Html}`);
    } else {
      assert.doesNotMatch(s2Html, /bot-inline-worker-elapsed/);
    }

    // 3. S4 BotWorkSessionRow renders exact badgeLabel, tone, and unified duration
    const summary: MatterSummary = {
      matterId: `m-${scenario.name}`,
      number: 58,
      title: scenario.name,
      status: 'in_progress',
      needsYou: false,
      waitReason: null,
      cancelReason: null,
      cancelSettling: false,
      revision: 2,
      briefRevision: 1,
      lastEffectiveChangeAt: '2026-12-17T06:00:00Z',
      presentation: pres,
    };
    const s4Html = renderToStaticMarkup(createElement(BotWorkSessionRow, {
      row: {
        id: `matter:${summary.matterId}`,
        matterId: summary.matterId,
        matterNumber: 58,
        title: summary.title,
        timestamp: summary.lastEffectiveChangeAt,
        lane: 'doing',
        status: 'blocked',
        target: { kind: 'matter', matter: summary },
      },
      now: Date.parse('2026-12-17T06:01:00Z'),
      i18n: zh,
      onOpen() {},
    }));
    assert.ok(s4Html.includes(expectedLabel), `S4 missing "${expectedLabel}": ${s4Html}`);
    assert.ok(s4Html.includes(`data-tone="${scenario.expectedTone}"`), `S4 missing tone "${scenario.expectedTone}": ${s4Html}`);
    if (expectedDur) {
      assert.ok(s4Html.includes(expectedDur.replace('<', '&lt;')), `S4 missing duration "${expectedDur}": ${s4Html}`);
    } else {
      assert.doesNotMatch(s4Html, /bot-work-matter-duration/);
    }

    // 4. S6 BotSidebarTasks renders exact badgeLabel & unified duration
    const s6Html = renderToStaticMarkup(createElement(BotSidebarTasks, {
      workspaceId: 'ws-1',
      botName: 'Peer',
      tasks: [{
        sessionId: session.sessionId,
        title: session.title,
        status: session.status,
        updatedAt: session.spawnedAt,
        presentation: pres,
        durationMs: pres.durationMs,
      }],
      total: 1,
      activeSessionId: null,
      expandedMore: false,
      i18n: zh,
      onOpenTask() {},
    }));
    assert.ok(s6Html.includes(expectedLabel), `S6 missing "${expectedLabel}": ${s6Html}`);
    if (expectedDur) {
      assert.ok(s6Html.includes(expectedDur.replace('<', '&lt;')), `S6 missing duration "${expectedDur}": ${s6Html}`);
    } else {
      assert.doesNotMatch(s6Html, /bot-sidebar-task-duration/);
    }
  }
});

test('E02-v2 S1/S3 Receipt renders MarkdownMessage (never raw <p>) strictly for unacked exceptions and exits immediately when acked', () => {
  const unackedItem = {
    matterId: 'm-err',
    number: 61,
    briefRevision: 1,
    version: 3,
    resultId: 'res-61',
    executionOutcome: 'unknown',
    verification: { status: 'unknown', deliveryValidity: 'valid', l1: 'passed', l2: null, reasonCodes: [] },
    finalization: { status: 'failed', summary: '### 异常摘要\n\n- **已保留 4 条命令记录**' },
    timeline: { status: 'none' },
    semanticCode: 'finalization_failed',
    display: { zh: '#61 磁盘清理', en: '#61 Disk cleanup' },
    presentation: FIVE_CANONICAL_STATES[3].presentation,
    actionIds: [],
  } as unknown as MatterProjectionV2;

  const ackedItem = {
    ...unackedItem,
    timeline: { status: 'acked', messageId: 'tl-61' },
    finalization: { status: 'completed', summary: '### 已入轴自然汇报' },
  } as unknown as MatterProjectionV2;

  const mockProjection = {
    active: true,
    locale: 'zh' as const,
    snapshot: { generation: 2, snapshotSeq: 9, items: [unackedItem, ackedItem], attempts: [], rail: [], actions: [] },
    actions: [],
    busy: undefined,
    act: async () => 'committed',
    refresh: async () => {},
  };

  const { Receipt, ProjectionRail } = transpileLoad('conversation/ProjectionSurfaces.tsx', {
    '../state/projectionSnapshot': { quarantineMessage: () => '' },
    './QuietEventRow': { QuietEventRow: () => null, ReplyEntities: ({ children }: { children: React.ReactNode }) => createElement('div', { 'data-reply-entities': 'true' }, children) },
    '../state/quietFeedGrouping': quietFeedGrouping,
    '../state/projectionAnchoring': anchoring,
    '../state/taskExecutionDuration': taskExecutionDuration,
    '../../chat/components/markdown/MarkdownMessage': {
      MarkdownMessage: ({ content }: { content: string }) => createElement('div', { className: 'markdown-content', 'data-md': 'true' }, content),
    },
    '../../ui/icons/PeerIcon': { PeerIcon: icons.PeerIcon },
    '../state/useBotProjection': { useProjection: () => mockProjection },
  }) as typeof import('./conversation/ProjectionSurfaces');

  const unackedHtml = renderToStaticMarkup(createElement(Receipt, { item: unackedItem }));
  assert.match(unackedHtml, /data-md="true"/);
  assert.match(unackedHtml, /待对账/);
  assert.doesNotMatch(unackedHtml, /projection-actions/); // empty actions container MUST NOT render!
  assert.doesNotMatch(unackedHtml, /<p>###/);

  // Acked item is excluded from main chat Receipt anchoring (BotMessageList never mounts <Receipt> for acked items)!
  assert.equal(anchoring.isUnackedExceptionMatter(unackedItem), true);
  assert.equal(anchoring.isUnackedExceptionMatter(ackedItem), false);
  const partitioned = anchoring.partitionAnchoredExceptionReceipts([], mockProjection.snapshot as unknown as ReadProjectionV1Response);
  assert.deepEqual(partitioned.trailing.map(m => m.matterId), ['m-err']);
  assert.equal(partitioned.afterRowId.size, 0);

  // ProjectionRail returns empty string (null) when no active unfolded non-Matter events exist!
  const railHtml = renderToStaticMarkup(createElement(ProjectionRail, {}));
  assert.equal(railHtml, '');
});

test('E02-v2 S5 MatterDossier & S7 TaskBranchLineage de-Git non-git_worktree (in_place) and smooth-render legacy no-spec matters', () => {
  const { MatterDossier } = transpileLoad('matter/MatterDossier.tsx', {
    '../../clientApi': { clientApi: { projectMatter: async () => ({ ok: true, events: [], latestSeq: 0 }) } },
    '../../workbench/file-preview/MarkdownDocument': { MarkdownDocument: () => null },
    '../../ui/icons': icons,
    '../state/matterDisplayState': matterDisplayState,
    './MatterEvidence': { MatterEvidence: () => null, MatterSettledEvidence: () => null, matterEvidenceTask: () => undefined },
    './MatterPrimitives': { MatterTime: () => null },
    './focusSlot': focusSlot,
    './MatterDetailsPanel': { MatterDetailsPanel: () => null, ParallelRunsList: () => null },
    './collaboration': {
      artifactEmptyCopy: () => '',
      artifactFailureCopy: () => null,
      buildLiveRunProgress: () => null,
      diffArtifactPath: () => '',
      diffLinePrefix: () => '',
      diffLines: () => [],
      foldMatterTimelineMilestones: () => [],
      foldedStatusUpdatesLabel: () => '',
      formatBytes: () => '0 B',
      matterDossierVisible: () => true,
      matterRevisionVisible: () => false,
      mergeMatterEvents: () => [],
      openTimelineArtifact: () => ({ tab: 'report' }),
      parseDiffDocument: () => null,
      readMatterArtifact: async () => ({ text: '', totalBytes: 0, truncated: false }),
      reportReadTarget: () => ({ empty: true }),
      resolveDossierTab: (t?: string) => t ?? 'report',
      revisionOperationId: () => 'op',
      submitMatterRevision: async () => ({ status: 'accepted' }),
    },
  }) as typeof import('./matter/MatterDossier');

  const inPlaceMatter: Matter = {
    matterId: 'm-ops',
    number: 62,
    title: '非 Git 磁盘清理',
    goal: '清理 /tmp 临时文件',
    doneMeans: '完成清理',
    status: 'delivered',
    needsYou: false,
    revision: 2,
    briefRevision: 1,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-17T06:00:00Z',
    origin: { kind: 'bot_chat' },
    deliveryHistory: [],
    workspaceBinding: 'in_place',
    specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 'a', bytes: 10, version: 1, createdAt: '2026-12-17T06:00:00Z' },
    latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'b', bytes: 42, version: 1, createdAt: '2026-12-17T06:01:00Z' },
  };
  const inPlaceHtml = renderToStaticMarkup(createElement(MatterDossier, {
    workspaceId: 'w',
    matter: inPlaceMatter,
    isZh: true,
    onRefresh() {},
  }));
  assert.doesNotMatch(inPlaceHtml, /data-dossier-tab="diff"/, 'in_place matter must hide Diff tab');
  assert.match(inPlaceHtml, /data-dossier-tab="report"/);

  const legacyNoSpecMatter: Matter = {
    ...inPlaceMatter,
    matterId: 'm-legacy',
    workspaceBinding: undefined,
    specArtifact: undefined,
    latestReportArtifact: undefined,
    legacyCompat: true,
  };
  const legacyHtml = renderToStaticMarkup(createElement(MatterDossier, {
    workspaceId: 'w',
    matter: legacyNoSpecMatter,
    isZh: true,
    onRefresh() {},
  }));
  assert.doesNotMatch(legacyHtml, /data-dossier-tab="spec"/, 'legacy no-spec matter hides empty Spec tab');
  assert.doesNotMatch(legacyHtml, /data-dossier-tab="diff"/, 'legacy no-spec matter hides empty Diff tab');
  assert.match(legacyHtml, /aria-selected="true"[^>]*data-dossier-tab="timeline"/, 'legacy no-spec matter defaults to timeline tab');

  const { TaskBranchLineage } = transpileLoad('task-workspace/TaskBranchLineage.tsx', {
    '../../ui/icons': icons,
  }) as typeof import('./task-workspace/TaskBranchLineage');
  const lineageHtml = renderToStaticMarkup(createElement(TaskBranchLineage, {
    binding: { executionIsolation: 'none', targetBranch: 'main' },
    workspaceBinding: 'in_place',
    i18n: zh,
    onOpen() {},
  }));
  assert.equal(lineageHtml, '', 'in_place task suppresses fake Git branch lineage bar');
});

test('E02-v2 S8 BotAttentionBadge & AttentionSheet stay 100% synced with read_projection_v1 snapshot.actions (same source as ProjectionBar)', () => {
  attentionStore.clearProjectionAttention();
  try {
    const snap = {
      schemaVersion: 1,
      generation: 3,
      snapshotSeq: 12,
      logicalConversationId: 'L-1',
      segmentNo: 1,
      sourceWatermarks: {},
      items: [{
        matterId: 'm-59',
        number: 59,
        briefRevision: 1,
        version: 2,
        executionOutcome: 'completed',
        verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
        finalization: { status: 'completed' },
        timeline: { status: 'acked', messageId: 'tl-59' },
        semanticCode: 'needs_you',
        display: { zh: '#59 修复缓存', en: '#59 Fix cache' },
        presentation: FIVE_CANONICAL_STATES[1].presentation,
        actionIds: ['act-gate-59'],
      }],
      attempts: [],
      rail: [],
      actions: [
        {
          actionId: 'act-gate-59',
          kind: 'decision_gate',
          version: 2,
          subject: { gateId: 'g-59' },
          display: { zh: '需要确认未提交改动', en: 'Confirm uncommitted changes' },
          enabled: true,
        },
        {
          actionId: 'act-retry-1',
          kind: 'retry_attempt',
          version: 1,
          subject: { attemptId: 'att-1' },
          display: { zh: '重试发送', en: 'Retry send' },
          enabled: true,
        },
      ],
    } as unknown as ReadProjectionV1Response;

    // Before projection publishes, badge falls back to legacy item.state.needsYou
    assert.equal(attentionStore.resolveAttentionBadgeCount('ws-1', 7), 7);

    // Once projection publishes, badge count equals exact ProjectionBar availableActions count (2)!
    attentionStore.publishProjectionAttention('ws-1', snap);
    assert.equal(attentionStore.resolveAttentionBadgeCount('ws-1', 7), 2);

    // AttentionSheet merges snapshot.actions and deduplicates legacy decision_gate for the same workspace
    const merged = attentionStore.mergeAttentionWithProjection('ws-1', [
      {
        id: 'legacy-gate-dup',
        workspaceId: 'ws-1',
        botName: 'Peer',
        kind: 'question',
        title: 'Duplicate gate',
        card: { cardId: 'c1', kind: 'decision_gate', content: '', actions: [{ id: 'open_matter', channel: 'x', payload: { gateId: 'g-59' } }] },
      },
      {
        id: 'direct-tool-approval',
        workspaceId: 'ws-1',
        botName: 'Peer',
        kind: 'approval',
        title: 'Run df -h',
        card: { cardId: 'c2', kind: 'approval', content: 'df -h', actions: [] },
      },
    ], 'zh');

    assert.equal(merged.projected.length, 2);
    assert.equal(merged.projected[0]!.badgeLabel, '有未提交改动');
    assert.equal(merged.projected[0]!.tone, 'warn');
    assert.deepEqual(merged.legacy.map(i => i.id), ['direct-tool-approval']);
  } finally {
    attentionStore.clearProjectionAttention();
  }
});

test('E02-v2 en locale parity check across MatterPresentationV1', () => {
  const dirty = FIVE_CANONICAL_STATES[1]!.presentation;
  const session = drawerState.readDrawerSession({
    sessionId: 'sess-en',
    title: 'Dirty en',
    status: 'verification_failed',
    spawnedAt: '2026-12-17T00:00:00Z',
    presentation: dirty,
  })!;
  assert.equal(drawerState.formatDrawerSessionStatus(session, en), 'Uncommitted changes');
  assert.equal(workerStatusMod.workerStatus(session, en).text, 'Uncommitted changes');
  assert.equal(verdictStripMod.verdictStrip({ sessionId: 'sess-en', outcome: 'failed', workerModel: 'm', verifierModel: 'v', sameSource: false, checks: [], reviewAttempts: [], outputs: [] }, false, dirty).label, 'Uncommitted changes');
});
