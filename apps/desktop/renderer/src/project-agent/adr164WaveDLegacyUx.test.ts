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
import type { Matter, MatterPresentationV1, MatterSummary } from '@peer-agent/protocol';
import * as matterDisplayState from './state/matterDisplayState.ts';
import * as drawerState from './state/drawerState.ts';
import * as botWorkPanelState from './state/botWorkPanelState.ts';
import * as taskExecutionDuration from './state/taskExecutionDuration.ts';
import * as collaboration from './matter/collaboration.ts';
import * as focusSlot from './matter/focusSlot.ts';
import * as projectionAnchoring from './state/projectionAnchoring.ts';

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

test('ADR 164 Wave D1: matterState bounds initial closed archive prefetch to 30', () => {
  const { INITIAL_CLOSED_MATTER_LIMIT } = transpileLoad('matter/matterState.ts', {
    './finalizationRefresh': { finalizationRefresh: () => null },
    '../../clientApi': { clientApi: {} },
    '../state/botActivityState': { activityFromConversationSnapshot: () => null, isActivityRunning: () => false, mergeBotActivity: () => null },
    '../state/conversationRefresh': { createConversationRefresh: () => ({}) },
    '../state/conversationTransient': { createTransientRefresh: () => ({}), transientAvailability: () => 'ready', transientPendingAvailability: () => 'ready' },
    '../state/botSwitchViewCache': { isBotDisplayInvalidation: () => false },
    '../state/botDirectSteps.ts': { readDirectSteps: () => [] },
    '../state/useBotSwitchView': { useBotSwitchSlot: () => undefined },
    '../state/useBotConversation': { shouldAcceptBotActivity: () => false },
  }) as typeof import('./matter/matterState');
  assert.equal(INITIAL_CLOSED_MATTER_LIMIT, 30);
  const src = readFileSync(join(rootDir, 'matter/matterState.ts'), 'utf8');
  assert.match(src, /deliveredLimit:\s*INITIAL_CLOSED_MATTER_LIMIT/);
  assert.doesNotMatch(src, /deliveredLimit:\s*100/);
});

test('ADR 164 Wave D3.2: legacy no-spec & no-report MatterDossier defaults directly to timeline and hides empty Report/Spec/Diff tabs', () => {
  const { MatterDossier } = transpileLoad('matter/MatterDossier.tsx', {
    '../../clientApi': { clientApi: {} },
    '../../workbench/file-preview/MarkdownDocument': { MarkdownDocument: () => null },
    '../../ui/icons': icons,
    '../state/matterDisplayState': matterDisplayState,
    './MatterEvidence': {
      MatterEvidence: () => null,
      MatterSettledEvidence: () => null,
      matterEvidenceTask: () => undefined,
    },
    './MatterPrimitives': { MatterTime: () => null },
    './focusSlot': focusSlot,
    './MatterDetailsPanel': { MatterDetailsPanel: () => null, ParallelRunsList: () => null },
    './collaboration': collaboration,
  }) as typeof import('./matter/MatterDossier');

  const legacyEmptyArtifacts: Matter = {
    matterId: 'm-legacy-empty',
    number: 18,
    title: '迁移自旧版的无制品任务',
    goal: '继续排查历史问题',
    status: 'waiting',
    legacyCompat: true,
    revision: 2,
    briefRevision: 1,
    latestSeq: 3,
    lastEffectiveChangeAt: '2026-12-17T08:00:00.000Z',
    needsYou: false,
    cancelReason: null,
    cancelSettling: false,
    doneMeans: [],
    origin: { kind: 'user', ref: 'in-1' },
    deliveryHistory: [],
  };

  const html = renderToStaticMarkup(createElement(MatterDossier, {
    workspaceId: 'w-1',
    matter: legacyEmptyArtifacts,
    isZh: true,
    onRefresh() {},
    activities: [{
      activityId: 'a-1',
      seq: 1,
      kind: 'created',
      actorKind: 'user',
      body: '历史记录正常可读',
      payload: {},
      createdAt: '2026-12-17T08:00:00.000Z',
    }],
  }));

  assert.doesNotMatch(html, /data-dossier-tab="spec"/, 'empty Spec tab must be hidden');
  assert.doesNotMatch(html, /data-dossier-tab="report"/, 'empty Report tab must be hidden when legacy has no report.md');
  assert.doesNotMatch(html, /data-dossier-tab="diff"/, 'empty Diff tab must be hidden');
  assert.match(html, /aria-selected="true"[^>]*data-dossier-tab="timeline"/, 'must default directly to timeline');
  assert.doesNotMatch(html, /制品不可用|spec\.md|MATTER_UNAVAILABLE/, 'must never show missing artifact error');
});

test('ADR 164 Wave D3.3: BotWorkSessionRow consumes backend MatterPresentationV1 close_matter action without private state inference', () => {
  const { BotWorkSessionRow } = transpileLoad('conversation/BotWorkSessionRow.tsx', {
    '../ExecutorIcon': { FrozenExecutorBadge: () => null },
    '../../ui/icons': icons,
    '../state/drawerState': drawerState,
    '../state/matterDisplayState': matterDisplayState,
    '../matter/collaboration': collaboration,
    '../state/botWorkPanelState': botWorkPanelState,
    '../state/taskExecutionDuration': taskExecutionDuration,
  }) as typeof import('./conversation/BotWorkSessionRow');

  const presentation: MatterPresentationV1 = {
    phase: 'effect_unknown',
    tone: 'warn',
    badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
    detailLine: { zh: '执行状态未确认，需人工核对后决定后续', en: 'Execution state unconfirmed; reconcile before continuing' },
    attentionFlags: [],
    actions: [
      { actionId: 'reconcile-m-9', kind: 'reconcile_unknown', label: { zh: '核对执行效果', en: 'Reconcile effects' }, enabled: true, priority: 5 },
      { actionId: 'close_matter-m-9', kind: 'close_matter', label: { zh: '核对并关闭', en: 'Reconcile & close' }, enabled: true, priority: 15 },
      { actionId: 'open_detail-m-9', kind: 'open_detail', label: { zh: '查看详情', en: 'View details' }, enabled: true, priority: 20 },
    ],
  };

  const summary: MatterSummary = {
    matterId: 'm-9',
    number: 9,
    title: '遗留待对账任务',
    status: 'delivered',
    legacyCompat: true,
    revision: 4,
    briefRevision: 1,
    lastEffectiveChangeAt: '2026-12-17T08:00:00.000Z',
    needsYou: true,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    presentation,
  };

  const row: botWorkPanelState.WorkPanelRow = {
    id: 'matter:m-9',
    lane: 'needsYou',
    title: summary.title,
    status: 'attention',
    timestamp: summary.lastEffectiveChangeAt,
    matterId: summary.matterId,
    matterNumber: summary.number,
    target: { kind: 'matter', matter: summary },
  };

  const zhHtml = renderToStaticMarkup(createElement(BotWorkSessionRow, {
    row,
    now: Date.parse('2026-12-17T08:05:00.000Z'),
    presentation,
    i18n: zh,
    onOpen() {},
    async onQuickCancel() { return true; },
  }));
  assert.match(zhHtml, /title="核对并关闭"/, 'zh quick close must surface backend Reconcile & close copy');
  assert.match(zhHtml, /待对账/);
  assert.match(zhHtml, /data-icon="close"/, 'must use PeerIcon SVG');

  const enHtml = renderToStaticMarkup(createElement(BotWorkSessionRow, {
    row,
    now: Date.parse('2026-12-17T08:05:00.000Z'),
    presentation,
    i18n: en,
    onOpen() {},
    async onQuickCancel() { return true; },
  }));
  assert.match(enHtml, /title="Reconcile &amp; close"/, 'en quick close must surface backend Reconcile & close copy');
  assert.match(enHtml, /Needs reconciliation/);
});

test('ADR 164 Wave D3.4: HistorySheet & MatterSplit expose Frost v2 read-only archive badge and main-chat quote prompt', () => {
  const {
    LEGACY_ARCHIVE_BADGE_ZH,
    LEGACY_ARCHIVE_BADGE_EN,
    buildArchiveQuotePrompt,
  } = transpileLoad('HistorySheet.tsx', {
    '../app/components/Overlay': { Overlay: () => null },
    '../clientApi': { clientApi: {} },
    '../app/components/Dropdown': { Dropdown: () => null },
    '../chat/components/markdown/MarkdownMessage': { MarkdownMessage: () => null },
    '../ui/icons': icons,
    './state/drawerState': drawerState,
    './state/historyPresentation': { historyTitle: () => 'Old Thread' },
    './HistoryConversationList': { HistoryConversationList: () => null },
  }) as typeof import('./HistorySheet');

  assert.equal(LEGACY_ARCHIVE_BADGE_ZH, '迁移自旧版 · 只读归档');
  assert.equal(LEGACY_ARCHIVE_BADGE_EN, 'Migrated from legacy version · Read-only archive');

  const zhPrompt = buildArchiveQuotePrompt({
    title: '旧版接口迁移',
    lines: [{ role: 'user', text: '帮我检查一下数据库兼容层' }],
    isZh: true,
  });
  assert.match(zhPrompt, /迁移|归档/);
  assert.match(zhPrompt, /旧版接口迁移/);
  assert.match(zhPrompt, /帮我检查一下数据库兼容层/);

  const enPrompt = buildArchiveQuotePrompt({
    title: 'Legacy API migration',
    lines: [{ role: 'assistant', text: 'Schema v9 check complete.' }],
    isZh: false,
  });
  assert.match(enPrompt, /read-only legacy archive/i);
  assert.match(enPrompt, /Legacy API migration/);
  assert.match(enPrompt, /Schema v9 check complete\./);

  const splitSrc = readFileSync(join(rootDir, 'workspace/MatterSplit.tsx'), 'utf8');
  assert.match(splitSrc, /迁移自旧版 · 只读归档/);
  assert.match(splitSrc, /Migrated from legacy version · Read-only archive/);
  assert.match(splitSrc, /data-archive-action="continue-in-main-chat"/);
  assert.match(splitSrc, /PeerIcon name="historyLog"/);
});

test('ADR 164 Wave D review fix #1: isUnackedExceptionMatter exits Receipt immediately for reconciled-cancelled or superseded matters', () => {
  const anchoring = projectionAnchoring;

  const activeUnknown: protocol.MatterProjectionV2 = {
    matterId: 'm-12',
    number: 12,
    briefRevision: 1,
    version: 1,
    runId: 'r-12',
    resultId: 'res-12',
    executionOutcome: 'unknown',
    verification: { status: 'unknown', l1: 'pending', l2: null, deliveryValidity: 'incomplete', reasonCodes: [] },
    finalization: { status: 'unknown' },
    timeline: { status: 'unknown' },
    resourceAvailability: 'none',
    semanticCode: 'reconcile',
    display: { zh: '#12 迁移遗留待对账任务 · 执行结果待对账', en: '#12 Legacy · Reconciliation required' },
    actionIds: ['reconcile-m-12'],
    presentation: {
      phase: 'effect_unknown',
      tone: 'warn',
      badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
      detailLine: { zh: '执行状态未确认，需人工核对后决定后续', en: 'Execution state unconfirmed; reconcile before continuing' },
      attentionFlags: [],
      actions: [],
    },
  };
  assert.equal(anchoring.isUnackedExceptionMatter(activeUnknown), true);

  const reconciledCancelled: protocol.MatterProjectionV2 = {
    ...activeUnknown,
    finalization: { status: 'superseded' },
    timeline: { status: 'none' },
    semanticCode: 'cancelled',
    display: { zh: '#12 迁移遗留待对账任务 · 已取消', en: '#12 Legacy · Cancelled' },
    actionIds: [],
    presentation: {
      phase: 'cancelled',
      tone: 'neutral',
      badgeLabel: { zh: '已取消', en: 'Cancelled' },
      attentionFlags: [],
      actions: [],
    },
  };
  assert.equal(anchoring.isUnackedExceptionMatter(reconciledCancelled), false);

  const cancelledPhaseOnly: protocol.MatterProjectionV2 = {
    ...activeUnknown,
    finalization: { status: 'pending' },
    timeline: { status: 'none' },
    presentation: {
      phase: 'cancelled',
      tone: 'neutral',
      badgeLabel: { zh: '已取消', en: 'Cancelled' },
      attentionFlags: [],
      actions: [],
    },
  };
  assert.equal(anchoring.isUnackedExceptionMatter(cancelledPhaseOnly), false);
});

test('ADR 164 Wave D review fix #2: Finalization omits duplicate detailLine and false superseded copy when MatterPresentationSummary owns presentation', () => {
  const { Finalization } = transpileLoad('matter/Finalization.tsx', {
    '../../chat/state/conversationStore': { conversationStore: { subscribe: () => () => {}, displaysWorkerPhase: () => false } },
    '../../app/state/visibleClock': { subscribeVisibleClock: () => () => {} },
    '../../clientApi': { clientApi: {} },
    '../../chat/components/markdown/MarkdownMessage': { MarkdownMessage: ({ content }: { content: string }) => createElement('div', null, content) },
    '../state/taskExecutionDuration': taskExecutionDuration,
    './collaboration': collaboration,
  }) as typeof import('./matter/Finalization');

  const presentation: MatterPresentationV1 = {
    phase: 'effect_unknown',
    tone: 'warn',
    badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
    detailLine: { zh: '执行状态未确认，需人工核对后决定后续', en: 'Execution state unconfirmed; reconcile before continuing' },
    attentionFlags: [],
    actions: [],
  };
  const unknownRun = {
    sessionId: 's-12',
    followUpEpoch: 0,
    role: 'worker',
    state: 'effect_unknown',
    finalizationState: { kind: 'unknown' },
  } as unknown as protocol.MatterRun;

  // When MatterDetailView already renders MatterPresentationSummary, omitPresentationDetail=true prevents duplicate bare detailLine.
  const omittedHtml = renderToStaticMarkup(createElement(Finalization, {
    workspaceId: 'w-1',
    matterId: 'm-12',
    run: unknownRun,
    zh: true,
    presentation,
    omitPresentationDetail: true,
  }));
  assert.equal(omittedHtml, '', 'must not render duplicate detailLine or empty Finalization wrapper');

  // Reconciled-and-cancelled superseded finalization without a real successor must not claim "已有新执行接替".
  const cancelledSupersededRun = {
    sessionId: 's-12',
    followUpEpoch: 0,
    role: 'worker',
    state: 'settled',
    finalizationState: { kind: 'superseded' },
  } as unknown as protocol.MatterRun;
  const cancelledPres: MatterPresentationV1 = {
    phase: 'cancelled',
    tone: 'neutral',
    badgeLabel: { zh: '已取消', en: 'Cancelled' },
    attentionFlags: [],
    actions: [],
  };
  const cancelledHtml = renderToStaticMarkup(createElement(Finalization, {
    workspaceId: 'w-1',
    matterId: 'm-12',
    run: cancelledSupersededRun,
    zh: true,
    presentation: cancelledPres,
    omitPresentationDetail: true,
  }));
  assert.equal(cancelledHtml, '', 'reconciled cancelled matter must not show false 已有新执行接替 banner');

  // Active running follow-up progress stays visible even when omitPresentationDetail=true.
  const runningFollowUp = {
    sessionId: 's-12',
    followUpEpoch: 0,
    role: 'worker',
    state: 'settled',
    finalizationState: { kind: 'running', startedAt: new Date().toISOString() },
  } as unknown as protocol.MatterRun;
  const runningHtml = renderToStaticMarkup(createElement(Finalization, {
    workspaceId: 'w-1',
    matterId: 'm-12',
    run: runningFollowUp,
    zh: true,
    presentation,
    omitPresentationDetail: true,
  }));
  assert.match(runningHtml, /主机器人正在收尾中/);
  assert.doesNotMatch(runningHtml, /执行状态未确认，需人工核对后决定后续/);

  const detailSrc = readFileSync(join(rootDir, 'matter/MatterDetailView.tsx'), 'utf8');
  assert.doesNotMatch(detailSrc, /<Finalization\b/);
});
