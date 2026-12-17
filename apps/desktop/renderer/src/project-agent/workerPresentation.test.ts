import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import * as react from 'react';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import { canCancelTask, indexBotWork, replyTaskReferences, replyWork, workProgress } from './state/botWorkState.ts';
import { sidebarActiveSessionsOf, summarizeActiveSessions } from './state/botNavigationState.ts';
import type { BotListItem, BotProfile } from '@peer-agent/protocol';
import { conversationRuntimeKind } from './state/frozenRuntime.ts';
import { normalizeBotMessage } from './state/botConversationState.ts';
import { readDrawerSession } from './state/drawerState.ts';
import * as taskExecutionDuration from './state/taskExecutionDuration.ts';
import * as status from './state/workerStatus.ts';
import { formatBotListTime } from './state/botListState.ts';
import { sidebarSubtaskOwner } from './state/sidebarSubtasks.ts';
import * as drawerState from './state/drawerState.ts';
import * as matterDisplayState from './state/matterDisplayState.ts';
import { canQuickCancelMatter } from './matter/collaboration.ts';
import * as workPanelState from './state/botWorkPanelState.ts';
import * as agentActivityState from './state/agentActivityState.ts';
import * as protocol from '@peer-agent/protocol';
import type { ExecutorIcon as Executor } from './ExecutorIcon';
import type { ReplyTaskReferences as InlineFeed } from './conversation/ReplyTaskReferences';
import type { BotSidebarTasks as SidebarTree } from './BotSidebarTasks';
import type { BotWorkSessionRow as WorkPanelRow } from './conversation/BotWorkSessionRow';
import type { AgentActivityRow as ActivityRow } from './conversation/AgentActivityRow';

function loadComponent<T>(file: string, imports: Record<string, unknown> = {}): T {
  const exports = {};
  const compiled = ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  runInNewContext(compiled, {
    Date,
    exports,
    require(id: string) {
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react') return react;
      assert.ok(Object.hasOwn(imports, id), `Unexpected import ${id} in ${file}`);
      return imports[id];
    },
  });
  return exports as T;
}

const executors = loadComponent<typeof import('./ExecutorIcon')>('./ExecutorIcon.tsx', {
  './runtimeBrandCatalog': await import('./runtimeBrandCatalog.ts'),
  './styles/runtime-brand-icon.css': {},
});
const ExecutorIcon: typeof Executor = executors.ExecutorIcon;
const icons = {
  PeerIcon: ({ name, className }: { name: string; className?: string }) => createElement('svg', { 'data-icon': name, className }),
  CraftedObjectIcon: ({ kind }: { kind: string }) => createElement('svg', { 'data-crafted-kind': kind }),
};
const { BotSidebarTasks } = loadComponent<{ BotSidebarTasks: typeof SidebarTree }>('./BotSidebarTasks.tsx', {
  './ExecutorIcon': executors,
  './state/botListState': { formatBotListTime },
  './state/sidebarSubtasks': { sidebarSubtaskOwner },
  './state/workerStatus': status,
  './TaskExecutionDuration': { TaskExecutionDuration: () => null },
});
const { ReplyTaskReferences } = loadComponent<{ ReplyTaskReferences: typeof InlineFeed }>('./conversation/ReplyTaskReferences.tsx', {
  '../../app/state/visibleClock': await import('../app/state/visibleClock.ts'),
  '../../ui/icons': { PeerIcon: () => null },
  '../ExecutorIcon': executors,
  '../state/botWorkState': { replyTaskReferences },
  '../state/taskExecutionDuration': taskExecutionDuration,
  '../state/workerStatus': status,
  '../state/useBotProjection': { useProjection: () => undefined },
});
const { DelegatedWork } = loadComponent<typeof import('./conversation/DelegatedWork')>('./conversation/DelegatedWork.tsx', {
  '../../app/components/MotionDetails': { MotionDetails: 'details' },
  '../../ui/icons': icons,
  '../state/botWorkState': { workProgress },
  '../state/drawerState': drawerState,
  '../state/TaskCancellation': {
    TaskCancelButton: ({ task }: { task: { status: string | null; cancelable?: boolean } }) =>
      canCancelTask(task.status, task.cancelable) ? createElement('button', { 'data-cancel-task': true }) : null,
  },
  '../styles/bot-reply-context.css': {},
});
const { BotWorkSessionRow } = loadComponent<{ BotWorkSessionRow: typeof WorkPanelRow }>('./conversation/BotWorkSessionRow.tsx', {
  '@peer-agent/protocol': protocol,
  '../../ui/icons': icons,
  '../ExecutorIcon': executors,
  '../state/drawerState': drawerState,
  '../state/botWorkPanelState': workPanelState,
  '../state/matterDisplayState': matterDisplayState,
  '../state/taskExecutionDuration': taskExecutionDuration,
  '../matter/collaboration': { canQuickCancelMatter },
});
const composerImports = {
  '../../ui/icons': icons,
  '../ExecutorIcon': executors,
  '../state/drawerState': drawerState,
  '../state/botWorkState': { canCancelTask },
  '../state/botNavigationState': { summarizeActiveSessions },
};
const { ComposerTouchBar } = loadComponent<typeof import('./conversation/ComposerTouchBar')>('./conversation/ComposerTouchBar.tsx', composerImports);
const workingPlanStrip = loadComponent<typeof import('./task-workspace/TaskWorkingPlanStrip')>('./task-workspace/TaskWorkingPlanStrip.tsx', {
  '@peer-agent/i18n': { createI18n },
  '../../app/hooks/useMotionAllowed': { useMotionAllowed: () => true },
  '../../ui/icons': icons,
  '../styles/task-working-plan-strip.css': {},
});
const { TaskWorkspaceView } = loadComponent<typeof import('./task-workspace/TaskWorkspaceView')>('./task-workspace/TaskWorkspaceView.tsx', {
  './useParentActivity': { useParentActivity: () => false },
  './taskFollowUpDraft': await import('./task-workspace/taskFollowUpDraft.ts'),
  '@peer-agent/protocol': protocol,
  '../../clientApi': { clientApi: {} },
  '../../ui/icons': icons,
  '../../app/hooks/useCompositionGuard': { useCompositionGuard: () => ({}) },
  '../BotAccessControl': { BotAccessControl: () => null },
  '../state/drawerState': drawerState,
  '../state/TaskCancellation': { useTaskCancellation: () => ({ states: {}, cancel() {} }) },
  '../state/taskCancellationFocus': {},
  '../state/botWorkState': { canCancelTask },
  '../conversation/ComposerTouchBar': { ComposerTouchBar },
  '../drawer/ConversationScene': { ConversationSceneDrawer: () => null },
  '../coordination/CoordinationDecision': { CoordinationDecision: () => null },
  '../matter/Finalization': loadComponent('./matter/Finalization.tsx', {
    '../../chat/state/conversationStore': await import('../chat/state/conversationStore.ts'),
    '@peer-agent/protocol': protocol,
    '../../app/state/visibleClock': await import('../app/state/visibleClock.ts'),
    '../../clientApi': { clientApi: {} },
    '../../chat/components/markdown/MarkdownMessage': { MarkdownMessage: ({ content }: { content: string }) => createElement('div', { className: 'markdown-content' }, content) },
    '../state/taskExecutionDuration': taskExecutionDuration,
    './collaboration': {},
    '../styles/finalization.css': {},
  }),
  '../matter/matterState': { createMatterOperationIds: () => ({}) },
  './TaskBranchLineage': { TaskBranchLineage: () => null },
  './TaskEvidenceInspector': { TaskEvidenceInspector: () => null },
  './TaskWorkingPlanStrip': workingPlanStrip,
  './frozenTaskModel': { frozenTaskModel: () => null },
  './taskFailureReason': await import('./task-workspace/taskFailureReason.ts'),
  '../styles/bot-task-workspace.css': {},
  '../styles/bot-touchbar.css': {},
});
const { AgentActivityRow } = loadComponent<{ AgentActivityRow: typeof ActivityRow }>('./conversation/AgentActivityRow.tsx', {
  '../../ui/icons': { PeerIcon: () => null },
  '../ExecutorIcon': executors,
  '../state/agentActivityState': agentActivityState,
  '../state/drawerState': drawerState,
});
const i18n = createI18n('zh-CN');

test('Peer executor defaults to 14px, uses unique transparent eye masks and can expose a label', () => {
  const markup = renderToStaticMarkup(createElement(react.Fragment, null,
    createElement(ExecutorIcon), createElement(ExecutorIcon, { title: executors.executorDisplayName('peer', true) })));
  const ids = [...markup.matchAll(/<mask id="([^"]+)"/g)].map(match => match[1]);
  assert.equal(ids.length, 2);
  assert.equal(new Set(ids).size, 2);
  for (const id of ids) assert.ok(markup.includes(`fill="currentColor" mask="url(#${id})"`));
  assert.match(markup, /width="14" height="14"/);
  assert.match(markup, /aria-hidden="true"/);
  assert.match(markup, /aria-label="Peer 小猫 CLI"/);
  assert.equal(executors.executorDisplayName('opencode', false), 'OpenCode');
  assert.doesNotMatch(renderToStaticMarkup(createElement(ExecutorIcon, { kind: 'opencode', flowing: true })),
    /<mask|<linearGradient|motion-iridescent-flow/);
});

test('sidebar renders one semantic status dot and exposes the full worker status in each task label', () => {
  const cases = [
    { status: 'running', tone: 'active', label: '执行中' },
    { status: 'starting', tone: 'active', label: '执行中' },
    { status: 'verifying', tone: 'active', label: '正在核对结果' },
    { status: 'waiting_user', tone: 'warn', label: '待你确认' },
    { status: 'needs_user', tone: 'warn', label: '待你确认' },
    { status: 'result_ready', owner: 'user', reason: 'awaiting_human_gate', tone: 'warn', label: '待你确认' },
    { status: 'failed', tone: 'danger', label: '执行失败' },
    { status: 'result_ready', owner: 'bot', reason: 'verification_failed', tone: 'danger', label: '核对未通过' },
    { status: 'result_ready', owner: 'bot', reason: 'awaiting_acceptance_technical', tone: 'waiting', label: '等待主机器人汇报结果' },
    { status: 'result_ready', tone: 'waiting' },
    { status: 'queued', tone: 'queued' },
    { status: 'paused', tone: 'muted' },
    { status: 'accepted', tone: 'good', label: '已完成' },
    { status: 'cancelled', tone: 'muted', label: '已停止' },
  ] as const;
  const tasks = cases.map((item, index) => ({
    sessionId: String(index), title: `任务 ${index}`, status: item.status, updatedAt: '',
    followUp: 'owner' in item ? { owner: item.owner, reason: item.reason, inCurrentList: true } : undefined,
  }));
  const markup = renderToStaticMarkup(createElement(BotSidebarTasks, {
    workspaceId: 'ws', botName: 'Bot', tasks, total: tasks.length, activeSessionId: null,
    i18n, expandedMore: true, onOpenTask() {}, onToggleMore() {},
  }));
  assert.doesNotMatch(markup, /bot-sidebar-task-state|motion-spin/);

  const rows = [...markup.matchAll(/<button\b[^>]*data-session-id[^>]*>.*?<\/button>/g)].map(match => match[0]);
  assert.equal(rows.length, cases.length);
  for (const [index, item] of cases.entries()) {
    const row = rows[index]!;
    assert.ok(row.includes(`data-task-tone="${item.tone}"`));
    if ('label' in item) {
      assert.ok(row.includes(`title="任务 ${index} · ${item.label}"`));
      assert.ok(row.includes(`aria-label="任务 ${index} · ${item.label}"`));
    }
    assert.match(row, /<span class="bot-subtask-glyph" aria-hidden="true"><\/span><span class="bot-sidebar-task-title">/);
    assert.doesNotMatch(row, /<svg|motion-iridescent-flow/);
  }
});

test('sidebar presents four current host tasks plus overflow and retains the selected identity', () => {
  const live = Array.from({ length: 7 }, (_, index) => readDrawerSession({
    sessionId: `task-${index}`,
    status: index === 1 ? 'result_ready' : 'queued',
    title: `任务 ${index}`,
    followUp: index === 1
      ? { owner: 'bot', inCurrentList: true, reason: 'verification_failed' }
      : index === 5 ? { owner: 'none', inCurrentList: false, reason: 'settled' }
        : index === 6 ? { owner: 'none', inCurrentList: false, reason: 'obligation_indexed' }
          : { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  })!);
  const projection = sidebarActiveSessionsOf({} as BotListItem, live);
  const props = {
    workspaceId: 'ws', botName: 'Bot', tasks: projection.items, total: projection.total, activeSessionId: 'task-1',
    i18n, expandedMore: false, onOpenTask() {}, onToggleMore() {},
  };
  const collapsed = renderToStaticMarkup(createElement(BotSidebarTasks, props));
  assert.equal((collapsed.match(/data-session-id=/g) ?? []).length, 4);
  assert.match(collapsed, /data-session-id="task-1" data-task-tone="danger".*aria-current="page"/);
  assert.match(collapsed, /再显示 1 个任务/);
  const expanded = renderToStaticMarkup(createElement(BotSidebarTasks, { ...props, expandedMore: true }));
  assert.equal((expanded.match(/data-session-id=/g) ?? []).length, 5);
  assert.match(expanded, /收起部分任务/);
  assert.doesNotMatch(expanded, /data-session-id="task-[56]"|bot-sidebar-task-tag/);
});

test('inline workers prefer live status, keep the recorded fallback and retain unavailable references', () => {
  const live = readDrawerSession({ sessionId: 'review', status: 'result_ready', title: '复核变更',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' } })!;
  const messages = [
    { id: 'reply', kind: 'agent_reply', role: 'assistant', sources: ['review', 'finished'], meta: { sessionStates: [
      { sessionId: 'review', status: 'running' }, { sessionId: 'finished', status: 'accepted' },
    ] } },
    { id: 'legacy-reply', kind: 'agent_reply', role: 'assistant', sources: ['legacy'] },
  ].map(message => {
    const parsed = normalizeBotMessage(message);
    assert.ok(parsed);
    return parsed;
  });
  const rows = replyTaskReferences(messages, indexBotWork([live], true));
  const markup = renderToStaticMarkup(createElement(ReplyTaskReferences, { rows, i18n, onOpen() {} }));
  assert.match(markup, /data-session-id="review" data-tone="danger" title="复核变更 · 核对未通过"/);
  assert.match(markup, /data-session-id="finished" data-tone="good" title="[^"]*已完成"/);
  assert.match(markup, /data-session-id="legacy" data-tone="muted"/);
  assert.equal((markup.match(/data-executor-kind="peer"/g) ?? []).length, 3);
  assert.equal((markup.match(/class="bot-inline-worker-dot"/g) ?? []).length, 2);

  // Explicit live rows (e.g. while awaiting worker execution) render active dot & live status.
  const activeTask = readDrawerSession({
    sessionId: 'live-research',
    status: 'running',
    title: '调研主流 Agent 的 ACP 支持',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  })!;
  const liveMarkup = renderToStaticMarkup(createElement(ReplyTaskReferences, {
    rows: [{ id: 'live-research', session: activeTask, status: 'running' }],
    i18n,
    onOpen() {},
  }));
  assert.match(liveMarkup, /data-session-id="live-research" data-tone="active" title="调研主流 Agent 的 ACP 支持 · 执行中"/);
  assert.match(liveMarkup, /class="bot-inline-worker-dot"/);
});

test('delegated work keeps the task title when live facts are unavailable', () => {
  const session = readDrawerSession({ sessionId: 'review', title: '复核变更', status: 'verifying',
    verificationActive: true, cancelable: true })!;
  const reply = { sources: [session.sessionId], marks: [], meta: {}, replyTo: [] };
  const render = (available: boolean) => renderToStaticMarkup(createElement(DelegatedWork, {
    rows: replyWork(reply, indexBotWork([session], available)), botName: 'Peer', i18n, onOpen() {},
  }));
  const current = render(true);
  assert.match(current, /data-status="verifying"/);
  assert.match(current, /class="bot-work-status is-running">正在核对结果</);
  assert.match(current, /data-cancel-task/);

  const unavailable = render(false);
  assert.match(unavailable, /data-status="unavailable"/);
  assert.match(unavailable, /class="bot-work-title">复核变更</);
  assert.match(unavailable, /class="bot-work-status">状态暂不可用</);
  assert.doesNotMatch(unavailable, /is-running|正在核对结果|data-cancel-task/);
});

test('compact work rows use status icons while agent activity retains the Peer executor icon', () => {
  const taskSession = readDrawerSession({
    sessionId: 'acp-research',
    status: 'running',
    title: '调研主流 Agent 的 ACP 支持',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  })!;
  const taskMarkup = renderToStaticMarkup(createElement(BotWorkSessionRow, {
    row: workPanelState.workPanelGroups(null, indexBotWork([{ ...taskSession, startedAt: '2026-11-26T01:00:00Z' }], true)).doing[0],
    now: Date.parse('2026-11-26T01:05:00Z'),
    i18n,
    onOpen() {},
  }));
  assert.match(taskMarkup, /data-status="running"/);
  assert.match(taskMarkup, /viewBox="0 0 16 16"/);
  assert.match(taskMarkup, /class="bot-work-panel-row-title"><span class="bot-work-panel-row-title-text">调研主流 Agent 的 ACP 支持<\/span><\/span>/);
  assert.match(taskMarkup, /<time dateTime="2026-11-26T01:00:00Z" title="[^"]+">5m<\/time>/);
  assert.doesNotMatch(taskMarkup, /data-executor-kind/);

  const activityMarkup = renderToStaticMarkup(createElement(AgentActivityRow, {
    messageId: 'm-1',
    activity: { eventId: 'ev-1', sessionId: 'acp-research', name: '调研主流 Agent 的 ACP 支持', state: 'started' },
    workIndex: indexBotWork([taskSession], true),
    i18n,
    onOpen() {},
  }));
  assert.match(activityMarkup, /bot-agent-marker[^>]*data-agent-icon="[^"]+".*data-executor-kind="peer"/);
});

test('a compact row preserves the host reason for a human decision gate', () => {
  for (const [reason, statusLabel] of [['awaiting_human_gate', '预算已耗尽'], ['human_request', '等待你的选择']]) {
    const session = readDrawerSession({ sessionId: 'decision', title: '待处理', status: 'waiting_user', statusLabel,
      followUp: { owner: 'user', inCurrentList: true, reason } })!;
    const markup = renderToStaticMarkup(createElement(BotWorkSessionRow, {
      row: workPanelState.workPanelGroups(null, indexBotWork([session], true)).needsYou[0], now: Date.parse('2026-11-26T01:05:00Z'), i18n, onOpen() {},
    }));
    assert.ok(markup.includes(`aria-label="待处理 · ${statusLabel}"`));
    assert.ok(markup.includes(`title="待处理\n${statusLabel}"`));
  }
});

test('the archived ledger uses the catalog total instead of the loaded page', () => {
  assert.equal(workPanelState.workArchiveCount(49, 178, true), '178');
  assert.equal(workPanelState.workArchiveCount(178, 178, false), '178');
  assert.equal(workPanelState.workArchiveCount(49, 0, true), '49+');
  assert.equal(workPanelState.workPanelBadgeText(3), '3');
  assert.equal(workPanelState.workPanelBadgeText(120), '99+');
  assert.equal(workPanelState.workPanelBadgeCount(3, 1), 3);
  assert.equal(workPanelState.workPanelBadgeCount(0, 2), 2);
  assert.equal(workPanelState.workPanelBadgeCount(0, 0), 0);
});

test('task workspace Touch Bar animates only real execution or verification and uses the matching action', () => {
  const followUp = { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' };
  const renderWorkspace = (facts: Record<string, unknown>, locale: 'zh-CN' | 'en-US' = 'zh-CN', run?: Record<string, unknown>) => {
    const liveSession = readDrawerSession({ sessionId: 'task', title: 'Prepare report', cancelable: true, ...facts })!;
    const i18n = createI18n(locale);
    return renderToStaticMarkup(createElement(TaskWorkspaceView, {
      workspaceId: 'ws', workspacePath: '/fixture', profile: { displayName: 'Peer' } as BotProfile,
      matterRun: run as import('@peer-agent/protocol').MatterRun | undefined,
      sessionId: liveSession.sessionId, session: liveSession, title: liveSession.title, titleId: 'title',
      taskReport: { detail: null, state: 'ready', refresh() {} }, models: [], context: null, inspectorId: 'inspector', inspectorTab: null,
      inspectorTriggerRef: { current: null }, i18n, isZh: locale === 'zh-CN', onOpenInspectorTab() {}, onCloseInspector() {},
      onBackToBot() {}, onTaskConversation() {}, onOpenTask() {}, onCiteToBot() {}, async onRefreshSessions() {},
    }));
  };
  const workingPlan = {
    epoch: 0, revision: 1, updatedAt: '2026-11-27T00:00:00Z',
    total: 1, completed: 1, blocked: 0, steps: [{ title: 'Prepare report', status: 'completed' }],
  };
  const waiting = renderWorkspace({ status: 'waiting_agent', blockedReason: 'waiting_parent_agent', workingPlan });
  assert.match(waiting, /等待主 Bot ·/);
  assert.match(waiting, /协作助手已提问，等待主机器人回复/);
  assert.match(waiting, /aria-label="取消任务"/);
  assert.doesNotMatch(waiting, /motion-spin|>停止</);
  const awaiting = renderWorkspace({ status: 'result_ready', verificationActive: false, followUp, workingPlan });
  assert.match(awaiting, /aria-label="执行计划"/);
  assert.match(awaiting, /bot-tb-status-text">等待主机器人汇报结果/);
  assert.match(awaiting, /title="撤回任务" aria-label="撤回任务"><svg data-icon="close"><\/svg><span>撤回<\/span>/);
  assert.doesNotMatch(awaiting, /motion-spin|>停止</);
  assert.doesNotMatch(renderWorkspace({ status: 'result_ready', cancelable: false, followUp }), /撤回任务/);

  const ready = { status: 'result_ready', followUp, resultRevision: 'new' };
  const completed = { sessionId: 'task', resultRevision: 'new', finalizationState: { kind: 'completed' } };
  const reported = renderWorkspace(ready, 'zh-CN', completed);
  assert.match(reported, /已汇报，待确认/);
  assert.match(reported, /引用回对话.*起草重跑请求/);
  assert.doesNotMatch(reported, /等待主机器人汇报结果|撤回|motion-spin/);
  assert.match(renderWorkspace(ready, 'en-US', completed), /Reported · awaiting confirmation/);
  for (const change of [{ followUpEpoch: 1 }, { resultRevision: 'old' },
    { finalizationState: { kind: 'queued' } }, { finalizationState: { kind: 'running' } }]) {
    assert.match(renderWorkspace(ready, 'zh-CN', { ...completed, ...change }), /等待主机器人汇报结果.*撤回任务/);
  }

  const awaitingEnglish = renderWorkspace({ status: 'result_ready', followUp }, 'en-US');
  assert.match(awaitingEnglish, /Waiting for main bot report/);
  assert.match(awaitingEnglish, /title="Withdraw task" aria-label="Withdraw task"/);

  const verifying = renderWorkspace({ status: 'verifying', conversationId: 'live-verifier', verificationActive: true, followUp, workingPlan });
  assert.match(verifying, /aria-label="执行计划"/);
  assert.equal((verifying.match(/data-icon="loader" class="motion-spin"/g) ?? []).length, 1);
  assert.match(verifying, /bot-tb-status-text">正在核对结果/);
  assert.match(verifying, /data-icon="stop"><\/svg><span>停止<\/span>/);
  assert.doesNotMatch(verifying, /撤回任务/);

  const failedWithL2 = renderWorkspace({
    status: 'result_ready',
    followUp: { ...followUp, reason: 'verification_failed' },
    verificationV2: {
      revision: 'rev-1',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'passed' },
      semantic_verification: { state: 'rejected', failed_criteria: ['test'], missing_evidence: [], summary: 'Test failed', risks: [] },
    },
  });
  assert.match(failedWithL2, /data-tone="danger"[^>]*><svg data-icon="warning"><\/svg><\/span><span class="bot-tb-status-text">核对未通过/);
  assert.match(failedWithL2, /重新核验 \(1\/3\)/);
  assert.doesNotMatch(failedWithL2, /motion-spin|待汇报/);

  const dirtyWorktreeBlocked = renderWorkspace({
    status: 'result_ready',
    cancelable: true,
    followUp: { ...followUp, reason: 'verification_failed' },
    verificationV2: {
      revision: 'rev-dirty',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['dirty_worktree'] },
      semantic_verification: null,
    },
  });
  assert.match(dirtyWorktreeBlocked, /data-tone="warn"[^>]*><svg data-icon="warning"><\/svg><\/span><span class="bot-tb-status-text">工作树有未提交改动<\/span>/);
  assert.match(dirtyWorktreeBlocked, /关闭任务/);
  assert.match(dirtyWorktreeBlocked, /起草重跑请求/);
  assert.doesNotMatch(dirtyWorktreeBlocked, /重新核验|Re-verify|核对未通过/);

  const noCommitBlocked = renderWorkspace({
    status: 'result_ready',
    cancelable: true,
    followUp: { ...followUp, reason: 'verification_failed' },
  }, 'zh-CN', {
    sessionId: 'task',
    verificationV2: {
      revision: 'rev-empty',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['no_code_changes'] },
      semantic_verification: null,
    },
  });
  assert.match(noCommitBlocked, /bot-tb-status-text">本次未产生代码提交<\/span>/);
  assert.match(noCommitBlocked, /起草重跑请求/);
  assert.doesNotMatch(noCommitBlocked, /重新核验|Re-verify/);

  const cleanResearchDelivered = renderWorkspace({
    status: 'result_ready',
    resultRevision: 'rev-research',
    followUp,
    verificationV2: {
      revision: 'rev-research',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'passed' },
      semantic_verification: { state: 'skipped', reason: 'read_only_web_evidence' },
    },
  }, 'zh-CN', {
    sessionId: 'task',
    resultRevision: 'rev-research',
    finalizationState: { kind: 'completed', summary: '已汇报调研结论', replyMessageId: 'msg-1' },
  });
  assert.match(cleanResearchDelivered, /data-tone="good"[^>]*><svg data-icon="check"><\/svg><\/span><span class="bot-tb-status-text">已汇报，待确认<\/span>/);
  assert.match(cleanResearchDelivered, /引用回对话.*起草重跑请求/);
  assert.doesNotMatch(cleanResearchDelivered, /核对未通过|重新核验/);

  const streaming = renderWorkspace({ status: 'running', workerPhase: { phase: 'streaming', chars: 1200, elapsedMs: 3200 } });
  assert.match(streaming, /role="status">正在生成回复与报告…<span>已接收 1,200 字 · 3s<\/span>/);

  const silentRunningZh = renderWorkspace({
    status: 'running',
    statusLabel: '推进中断',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  }, 'zh-CN');
  assert.match(silentRunningZh, /bot-tb-status-text">仍在执行，暂无新输出<\/span>/);
  assert.match(silentRunningZh, /data-icon="stop"><\/svg><span>停止<\/span>/);
  assert.doesNotMatch(silentRunningZh, /推进中断/);

  const silentRunningEn = renderWorkspace({
    status: 'running',
    statusLabel: '推进中断',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  }, 'en-US');
  assert.match(silentRunningEn, /bot-tb-status-text">Still running · awaiting output<\/span>/);
  assert.doesNotMatch(silentRunningEn, /推进中断/);
});

test('the work panel and sidebar distinguish an awaiting report from a live verifier', () => {
  const followUp = { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' };
  const awaiting = readDrawerSession({
    sessionId: 'awaiting', status: 'result_ready', statusLabel: '结果待确认', report: { summary: '已生成结果' },
    verificationActive: false, followUp,
  })!;
  const verifying = readDrawerSession({ sessionId: 'verifying', status: 'verifying', verificationActive: true,
    verificationProgress: { continuationId: 'verify', startedAt: '2026-11-26T01:00:00Z', lastProgressAt: '2026-11-26T01:01:00Z',
      observationCount: 3, phase: 'tools' }, followUp })!;
  const row = (session: drawerState.DrawerSession) => renderToStaticMarkup(createElement(BotWorkSessionRow, {
    row: workPanelState.workPanelGroups(null, indexBotWork([session], true)).doing[0], now: Date.parse('2026-11-26T01:05:00Z'), i18n, onOpen() {},
  }));
  assert.match(row(awaiting), /aria-label="[^"]*等待主机器人汇报结果/);
  assert.doesNotMatch(row(awaiting), /已生成结果|motion-spin|正在核对结果/);
  assert.match(row(verifying), /aria-label="[^"]*正在核对结果/);
  assert.match(row(verifying), /data-status="running"/);
  assert.doesNotMatch(row(verifying), /已检查 3 项事实/);

  const projection = sidebarActiveSessionsOf({} as BotListItem, [awaiting, verifying]);
  const markup = renderToStaticMarkup(createElement(BotSidebarTasks, {
    workspaceId: 'ws', botName: 'Peer', tasks: projection.items, total: projection.total, activeSessionId: null,
    expandedMore: false, i18n, onOpenTask() {}, onToggleMore() {},
  }));
  const awaitingRow = markup.match(/<button[^>]*data-session-id="awaiting".*?<\/button>/)?.[0] ?? '';
  assert.match(awaitingRow, /data-task-tone="waiting" title="[^"]*等待主机器人汇报结果"/);
  assert.doesNotMatch(awaitingRow, /motion-iridescent-flow/);
  assert.match(markup, /data-session-id="verifying" data-task-tone="active" title="[^"]*正在核对结果"[^>]*><span class="bot-subtask-glyph"/);
});

test('withdrawal uses the shared confirmation before invoking cancel and leaves live stop immediate', async () => {
  const rpcCalls: unknown[] = [];
  const prompts: { title: string; message: string; confirmText: string; cancelText: string }[] = [];
  let resolveConfirm: (answer: boolean) => void = () => assert.fail('no confirmation is open');
  let rpcOk = true;
  let refreshes = 0;
  const cancellation = loadComponent<typeof import('./state/TaskCancellation')>('./state/TaskCancellation.tsx', {
    '../../clientApi': { clientApi: { async projectAgentCancelSession(input: object) {
      rpcCalls.push({ ...input });
      return { ok: rpcOk };
    } } },
    '../../app/components/ConfirmProvider': { useConfirm: () => (options: (typeof prompts)[number]) => {
      prompts.push(options);
      return new Promise<boolean>(resolve => { resolveConfirm = resolve; });
    } },
    '../../ui/icons': icons,
    './botWorkState': { canCancelTask },
    './drawerState': drawerState,
    './taskCancellationFocus': {},
    '../styles/bot-task-cancel.css': {},
  });
  const task = readDrawerSession({ sessionId: 'report', title: '检查变更', status: 'result_ready', cancelable: true,
    followUp: { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' } })!;
  let cancel: NonNullable<ReturnType<typeof cancellation.useTaskCancellation>>['cancel'] | undefined;
  function Capture() {
    cancel = cancellation.useTaskCancellation()?.cancel;
    return createElement(cancellation.TaskCancelButton, { task, i18n });
  }
  const markup = renderToStaticMarkup(createElement(cancellation.TaskCancellationProvider, {
    workspaceId: 'ws', async onRefresh() { refreshes++; }, children: createElement(Capture),
  }));
  assert.match(markup, /title="撤回任务" aria-label="撤回任务 检查变更"[^>]*><svg data-icon="close"><\/svg>撤回/);
  assert.ok(cancel);
  const decline = cancel(task, i18n);
  assert.equal(prompts.length, 1);
  assert.equal(prompts[0]?.title, '撤回任务');
  assert.equal(prompts[0]?.confirmText, '撤回');
  assert.equal(prompts[0]?.cancelText, '保留任务');
  assert.match(prompts[0]!.message, /检查变更.*移出当前列表.*已生成的正文与证据会保留/);
  assert.equal(await cancel(task, i18n), false, 'a second click cannot replace the open confirmation');
  assert.deepEqual(rpcCalls, []);
  resolveConfirm(false);
  assert.equal(await decline, false);
  assert.deepEqual(rpcCalls, []);

  const accept = cancel(task, i18n);
  resolveConfirm(true);
  assert.equal(await accept, true);
  assert.deepEqual(rpcCalls, [{ workspaceId: 'ws', sessionId: 'report', reason: 'user_cancelled' }]);
  assert.equal(refreshes, 1);
  assert.equal(await cancel({ ...task, cancelable: false }, i18n), false);
  assert.equal(prompts.length, 2);

  rpcOk = false;
  assert.equal(await cancel({ ...task, sessionId: 'check', status: 'verifying', verificationActive: true }, i18n), false);
  assert.deepEqual(rpcCalls[1], { workspaceId: 'ws', sessionId: 'check', reason: 'user_cancelled' });
  assert.equal(prompts.length, 2);
  assert.equal(refreshes, 2);
});

test('frozen runtime identity survives message, approval, task and Matter rendering independently of bot settings', () => {
  const identity = { runRuntimeKind: 'claude_code' as const };
  const msg = normalizeBotMessage({ id: 'turn', kind: 'agent_turn', meta: { runtimeIdentity: identity },
    cards: [{ kind: 'approval', cardId: 'approval', runtimeIdentity: identity }] });
  assert.equal(msg?.meta.runtimeIdentity?.runRuntimeKind, 'claude_code');
  assert.equal(msg?.cards[0]?.runtimeIdentity?.runRuntimeKind, 'claude_code');
  const session = readDrawerSession({ sessionId: 'run', runtimeIdentity: identity, status: 'running' });
  const badge = (value?: typeof session) => renderToStaticMarkup(createElement(executors.FrozenExecutorBadge, { identity: value?.runtimeIdentity }));
  assert.match(badge(session), /data-executor-kind="claude-code"/);
  assert.equal(badge(readDrawerSession({ sessionId: 'old', runtimeBinding: { kind: 'codex' } })), '');
  assert.equal(badge(readDrawerSession({ sessionId: 'old', runtimeIdentity: { runRuntimeKind: 'future' } })), '');
  assert.equal(executors.executorKindFromRuntime('acp', 'gemini-cli'), 'gemini-cli');
  assert.equal(executors.executorKindFromRuntime('acp', 'opencode'), 'opencode');
  assert.equal(executors.executorKindFromRuntime('acp', 'unregistered'), 'acp');
});

test('retry groups use the frozen identity of the specific reply turn', () => {
  const turn = (id: string, kind: string | undefined) => normalizeBotMessage({
    id, kind: 'agent_turn', meta: kind ? { runtimeIdentity: { runRuntimeKind: kind } } : {},
  })!;
  const messages = [turn('old', 'codex'), turn('current', 'claude_code')];
  const group = { type: 'reply' as const, id: 'aggregate', messages, aliases: [], replyTo: [], paragraphs: [] };
  const reply = (turnId: string) => normalizeBotMessage({ id: 'reply', kind: 'agent_reply', turnId })!;
  assert.equal(conversationRuntimeKind({ ...group, message: reply('current') }), 'claude_code');
  assert.equal(conversationRuntimeKind({ ...group, message: reply('unknown') }), undefined);
});

test('task list, task detail, approvals and Matter history keep their frozen engine after a Bot rebind', () => {
  const { ApprovalReceipt } = loadComponent<typeof import('./conversation/ApprovalReceipt')>('./conversation/ApprovalReceipt.tsx', {
    '../ExecutorIcon': executors, '../../ui/icons': icons, './approvalPresentation': {},
  });
  const { MatterRunDock } = loadComponent<typeof import('./matter/MatterRunDock')>('./matter/MatterRunDock.tsx', {
    '../ExecutorIcon': executors, '../../ui/icons': icons, '../state/TaskCancellation': {},
    './MatterPrimitives': { runSession: () => null, matterRunRole: () => 'worker', matterRunStatusLabel: () => 'completed' },
    './MatterVerification': {}, './matterState': { matterRunKey: () => 'run' }, '../state/taskExecutionDuration': {},
  });
  for (const external of [true, false]) {
    const runtimeIdentity = external ? { runRuntimeKind: 'codex' as const } : undefined;
    const frozenSession = { sessionId: 'run', status: 'running', runtimeIdentity };
    const frozenRun = { sessionId: 'run', followUpEpoch: 0, state: 'completed', runtimeIdentity };
    const frozenApproval = { cardId: 'decision', kind: 'approval' as const, content: 'review', runtimeIdentity };
    let profile = { runtimeBinding: { kind: 'codex' as protocol.RuntimeKind } };
    const read = () => {
      const session = readDrawerSession({ ...frozenSession, ...profile })!;
      const work = indexBotWork([session], true);
      const rows = sidebarActiveSessionsOf({ profile } as BotListItem, [session]);
      const run = { ...frozenRun, ...profile } as unknown as protocol.MatterRun;
      return [
        createElement(ApprovalReceipt, { card: { ...frozenApproval, ...profile }, i18n }),
        createElement(BotWorkSessionRow, { row: workPanelState.workPanelGroups(null, work).doing[0], now: 1, i18n, onOpen() {} }),
        createElement(BotSidebarTasks, { workspaceId: 'ws', botName: 'Peer', tasks: rows.items, total: rows.total, activeSessionId: null, expandedMore: false, i18n, onOpenTask() {}, onToggleMore() {} }),
        createElement(MatterRunDock, { runs: [run], workIndex: work, onRun() {}, i18n }),
      ].map(element => renderToStaticMarkup(element));
    };
    const original = read();
    profile = { runtimeBinding: { kind: 'peer' } };
    const rebound = read();
    for (const [i, markup] of rebound.entries()) {
      const engine = i === 3 ? '<code>Codex</code>' : 'data-executor-kind="codex"';
      assert.equal(original[i]?.includes(engine), external, original[i]);
      assert.equal(markup.includes(engine), external);
      assert.doesNotMatch(markup, /data-executor-kind="peer"/);
    }
  }
});

test('a cat badge paints the official engine svg and stays blank for Peer Core', async () => {
  const { botAvatarRuntimeProps, resolveBotChannelBadge } = await import('./botChannelBadge.ts');
  const cases = [
    [{ kind: 'codex' as const }, 'codex-acp'],
    [{ kind: 'claude_code' as const }, 'claude-acp'],
    [{ kind: 'acp' as const, acpProductId: 'opencode' }, 'opencode'],
    [{ kind: 'acp' as const, acpProductId: 'cursor' }, 'cursor'],
    [{ kind: 'acp' as const, acpProductId: 'github-copilot-cli' }, 'github-copilot-cli'],
    [{ kind: 'acp' as const, acpProductId: 'antigravity-acp' }, 'antigravity-acp'],
  ] as const;
  for (const [binding, brand] of cases) {
    const props = botAvatarRuntimeProps({ runtimeBinding: binding });
    assert.equal(resolveBotChannelBadge(props)?.kind, 'engine');
    const markup = renderToStaticMarkup(createElement(ExecutorIcon, {
      kind: props.executorKind,
      manifestId: props.runtimeManifestId,
      brandTone: 'brand',
      size: 16,
    }));
    assert.match(markup, /<svg/);
    assert.match(markup, new RegExp(`data-runtime-brand="${brand}"`));
    assert.doesNotMatch(markup, /llm-brand/);
  }
  const configured = {
    kind: 'project' as const,
    runtimeBinding: { kind: 'peer' as const },
    modelPolicy: { mode: 'fixed', channelId: 'minimax' },
  };
  const peer = botAvatarRuntimeProps(configured);
  assert.equal(resolveBotChannelBadge(peer), null);
});

test('workerStatus renders interrupted and awaiting_outcome tasks honestly as Interrupted with waiting tone', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  for (const state of ['interrupted', 'awaiting_outcome']) {
    assert.deepEqual(status.workerStatus({ status: state }, zh), { text: '已中断', tone: 'waiting' });
    assert.deepEqual(status.workerStatus({ status: state }, en), { text: 'Interrupted', tone: 'waiting' });
  }
});

test('sidebar external engine tasks keep both engine icon and status dot across tones while peer tasks keep bare dot', () => {
  const cases = [
    {
      sessionId: 'ag-active',
      title: 'Antigravity 执行中',
      status: 'running',
      tone: 'active',
      runtimeIdentity: { runRuntimeKind: 'acp' as const, manifestId: 'antigravity-acp' },
      brand: 'antigravity-acp',
    },
    {
      sessionId: 'codex-warn',
      title: 'Codex 待确认',
      status: 'waiting_user',
      tone: 'warn',
      runtimeIdentity: { runRuntimeKind: 'codex' as const },
      brand: 'codex-acp',
    },
    {
      sessionId: 'claude-danger',
      title: 'Claude 失败',
      status: 'failed',
      tone: 'danger',
      runtimeIdentity: { runRuntimeKind: 'claude_code' as const },
      brand: 'claude-acp',
    },
    {
      sessionId: 'codex-queued',
      title: 'Codex 排队中',
      status: 'queued',
      tone: 'queued',
      runtimeIdentity: { runRuntimeKind: 'codex' as const },
      brand: 'codex-acp',
    },
    {
      sessionId: 'peer-active',
      title: 'Peer 运行中',
      status: 'running',
      tone: 'active',
      runtimeIdentity: { runRuntimeKind: 'peer' as const },
      brand: null,
    },
  ] as const;

  const tasks = cases.map((item) => ({
    sessionId: item.sessionId,
    title: item.title,
    status: item.status,
    updatedAt: '',
    runtimeIdentity: item.runtimeIdentity,
  }));

  const markup = renderToStaticMarkup(createElement(BotSidebarTasks, {
    workspaceId: 'ws', botName: 'Bot', tasks, total: tasks.length, activeSessionId: null,
    i18n, expandedMore: true, onOpenTask() {}, onToggleMore() {},
  }));
  assert.doesNotMatch(markup, /motion-spin/);

  const rows = [...markup.matchAll(/<button\b[^>]*data-session-id[^>]*>.*?<\/button>/g)].map(match => match[0]);
  assert.equal(rows.length, cases.length);
  for (const [index, item] of cases.entries()) {
    const row = rows[index]!;
    assert.ok(row.includes(`data-task-tone="${item.tone}"`), row);
    if (item.brand) {
      assert.match(row, /<span class="bot-sidebar-task-executor" aria-hidden="true">/);
      assert.match(row, new RegExp(`<svg[^>]*data-runtime-brand="${item.brand}"`));
      assert.match(row, /<span class="bot-subtask-glyph bot-subtask-glyph--badge" aria-hidden="true"><\/span>/);
      assert.match(row, /<\/span><span class="bot-sidebar-task-title">/);
    } else {
      assert.doesNotMatch(row, /bot-sidebar-task-executor|<svg/);
      assert.match(row, /<span class="bot-subtask-glyph" aria-hidden="true"><\/span><span class="bot-sidebar-task-title">/);
    }
  }

  // Non-interactive peek variant renders the same external executor + status dot structure.
  const peekMarkup = renderToStaticMarkup(createElement(BotSidebarTasks, {
    workspaceId: 'ws', botName: 'Bot', tasks: [tasks[0]!], total: 1, activeSessionId: null,
    i18n, expandedMore: false,
  }));
  assert.match(peekMarkup, /<div class="bot-sidebar-task" data-task-tone="active"><span class="bot-sidebar-task-executor" aria-hidden="true"><svg[^>]*data-runtime-brand="antigravity-acp"[\s\S]*?<span class="bot-subtask-glyph bot-subtask-glyph--badge" aria-hidden="true"><\/span><\/span><span class="bot-sidebar-task-title">/);
});

test('sidebar-subtasks CSS reserves >= 14px leading track, animates only active tone, and disables pulse on reduced motion', () => {
  const css = readFileSync(new URL('./styles/sidebar-subtasks.css', import.meta.url), 'utf8');
  const firstTrack = css.match(/\.bot-sidebar-task \{[^}]*grid-template-columns:\s*(\d+(?:\.\d+)?)px\s+minmax\(0,\s*1fr\);/);
  assert.ok(firstTrack, 'Expected fixed px first grid column on .bot-sidebar-task');
  assert.ok(Number(firstTrack[1]) >= 14, `Leading column must fit 14px executor badge, got ${firstTrack[1]}px`);

  assert.doesNotMatch(css, /@keyframes\s/, 'sidebar-subtasks.css must reuse motion.css primitives instead of local @keyframes');
  assert.doesNotMatch(css, /motion-spin/);

  const activeGlyphRule = css.match(/:is\(\[data-tone="active"\],\s*\[data-task-tone="active"\]\)\s*\.bot-subtask-glyph[^{]*\{([^}]+)\}/);
  assert.ok(activeGlyphRule, 'Expected active .bot-subtask-glyph rule');
  assert.match(activeGlyphRule[1]!, /--bot-subtask-dot:\s*var\(--state-success\)/);
  assert.match(activeGlyphRule[1]!, /animation:\s*motion-pulse-soft\b/);

  const activeRippleRule = css.match(/:is\(\[data-tone="active"\],\s*\[data-task-tone="active"\]\)\s*\.bot-subtask-glyph::after[^{]*\{([^}]+)\}/);
  assert.ok(activeRippleRule, 'Expected active .bot-subtask-glyph::after ripple rule');
  assert.match(activeRippleRule[1]!, /animation:\s*motion-ripple\b/);

  for (const staticRule of [
    css.match(/:is\(\[data-tone="warn"\][^}]*\}/)?.[0] ?? '',
    css.match(/\[data-task-tone="good"\][^}]*\}/)?.[0] ?? '',
    css.match(/\[data-task-tone="danger"\][^}]*\}/)?.[0] ?? '',
  ]) {
    assert.ok(staticRule.length > 0);
    assert.doesNotMatch(staticRule, /\banimation\s*:/);
  }

  const reducedMotion = css.match(/@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n\}/);
  assert.ok(reducedMotion, 'Expected @media (prefers-reduced-motion: reduce) rule in sidebar-subtasks.css');
  assert.match(reducedMotion[1]!, /\.bot-subtask-glyph[\s\S]*?animation:\s*none/);
  assert.match(reducedMotion[1]!, /\.bot-subtask-glyph::after[\s\S]*?animation:\s*none/);
});

test('verification receipt overrides legacy waiting only for the same result', async () => {
  const { threadTaskReferences } = await import('./state/botWorkState.ts');
  const live = readDrawerSession({ sessionId: 'review', status: 'result_ready', title: '核对交付',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' } })!;
  const index = indexBotWork([{ ...live, matterId: 'm', followUpEpoch: 1, resultRevision: 'new' }], true);
  const message = normalizeBotMessage({ id: 'a', kind: 'agent_reply', role: 'assistant', sources: ['review'] })!;
  const row = { type: 'message' as const, message };
  for (const [epoch, revision, expected] of [[1, 'new', '核对未通过'], [0, 'new', '等待主机器人汇报结果'], [1, 'old', '等待主机器人汇报结果']] as const) {
    const notice = normalizeBotMessage({ id: 'n', kind: 'system_card', role: 'assistant', cards: [{
      cardId: 'n', kind: 'matter_verification', number: 58, matterId: 'm', sessionId: 'review',
      followUpEpoch: epoch, resultRevision: revision, briefRevision: 1,
    }] })!;
    const refs = threadTaskReferences([row, { type: 'message', message: notice }], index);
    const html = renderToStaticMarkup(createElement(ReplyTaskReferences, { rows: refs.get(row)!, i18n: createI18n('zh-CN'), onOpen() {} }));
    assert.ok(html.includes(expected), html);
  }
});

test('formatCompactElapsed formats compact duration boundaries honestly and rejects invalid values', () => {
  const { formatCompactElapsed, formatInlineWorkerElapsed, inlineElapsedNextDelay } = taskExecutionDuration;
  assert.equal(formatCompactElapsed(-1), '');
  assert.equal(formatCompactElapsed(Number.NaN), '');
  assert.equal(formatCompactElapsed(Number.POSITIVE_INFINITY), '');
  assert.equal(formatCompactElapsed(0), '');
  assert.equal(formatCompactElapsed(999), '<1s');
  assert.equal(formatCompactElapsed(5_000), '5s');
  assert.equal(formatCompactElapsed(59_999), '59s');
  assert.equal(formatCompactElapsed(60_000), '1m 00s');
  assert.equal(formatCompactElapsed(65_000), '1m 05s');
  assert.equal(formatCompactElapsed(338_000), '5m 38s');
  assert.equal(formatCompactElapsed(3_599_999), '59m 59s');
  assert.equal(formatCompactElapsed(3_780_000), '1h 03m');
  assert.equal(formatCompactElapsed(8_100_000), '2h 15m');

  assert.equal(formatInlineWorkerElapsed({ kind: 'settled', elapsedMs: 420 }, 0), '<1s');
  assert.equal(formatInlineWorkerElapsed({ kind: 'settled', elapsedMs: 134_000 }, 0), '2m 14s');
  assert.equal(inlineElapsedNextDelay(338_250), 750);
  assert.equal(inlineElapsedNextDelay(3_780_500), 59_500);
});

test('inline worker rows render live elapsed for active tasks, static duration for settled tasks, and omit queued or legacy rows', (t) => {
  const baseNow = Date.parse('2026-12-17T16:35:00.000Z');
  t.mock.method(Date, 'now', () => baseNow);

  const running = readDrawerSession({
    sessionId: 'inline-running',
    status: 'running',
    title: '架构改版后旧任务迁移兼容性与收尾实测',
    spawnedAt: '2026-12-17T16:28:00.000Z',
    startedAt: '2026-12-17T16:29:22.000Z',
  })!;
  const runningSpawnFallback = readDrawerSession({
    sessionId: 'inline-starting',
    status: 'starting',
    title: '初始化工作环境',
    spawnedAt: '2026-12-17T16:34:55.000Z',
  })!;
  const completed = readDrawerSession({
    sessionId: 'inline-done',
    status: 'accepted',
    title: '整理发布收尾检查项',
    spawnedAt: '2026-12-17T16:20:00.000Z',
    startedAt: '2026-12-17T16:21:00.000Z',
    endedAt: '2026-12-17T16:23:14.000Z',
  })!;
  const failed = readDrawerSession({
    sessionId: 'inline-failed',
    status: 'failed',
    title: '核验回归测试',
    startedAt: '2026-12-17T16:10:00.000Z',
    endedAt: '2026-12-17T17:13:00.000Z',
  })!;
  const queued = readDrawerSession({
    sessionId: 'inline-queued',
    status: 'queued',
    title: '等待排队执行',
    spawnedAt: '2026-12-17T16:30:00.000Z',
    startedAt: '2026-12-17T16:30:10.000Z',
  })!;
  const legacy = readDrawerSession({
    sessionId: 'inline-legacy',
    status: 'accepted',
    title: '无时间戳历史任务',
  })!;

  const rows = [
    { id: running.sessionId, session: running, status: 'running' as const },
    { id: runningSpawnFallback.sessionId, session: runningSpawnFallback, status: 'starting' as const },
    { id: completed.sessionId, session: completed, status: 'accepted' as const },
    { id: failed.sessionId, session: failed, status: 'failed' as const },
    { id: queued.sessionId, session: queued, status: 'queued' as const },
    { id: legacy.sessionId, session: legacy, status: 'accepted' as const },
  ];

  const html = renderToStaticMarkup(createElement(ReplyTaskReferences, { rows, i18n, onOpen() {} }));
  const buttons = [...html.matchAll(/<button\b[^>]*data-session-id="([^"]+)"[^>]*>.*?<\/button>/g)];
  assert.equal(buttons.length, 6);

  assert.match(buttons[0]![0], /data-session-id="inline-running"[^>]*title="架构改版后旧任务迁移兼容性与收尾实测 · 执行中 · 5m 38s"/);
  assert.match(buttons[0]![0], /<span class="bot-inline-worker-elapsed">5m 38s<\/span>/);
  assert.match(buttons[1]![0], /<span class="bot-inline-worker-elapsed">5s<\/span>/);
  assert.match(buttons[2]![0], /data-session-id="inline-done"[^>]*title="整理发布收尾检查项 · 已完成 · 2m 14s"/);
  assert.match(buttons[2]![0], /<span class="bot-inline-worker-elapsed">2m 14s<\/span>/);
  assert.match(buttons[3]![0], /<span class="bot-inline-worker-elapsed">1h 03m<\/span>/);
  assert.doesNotMatch(buttons[4]![0], /bot-inline-worker-elapsed/);
  assert.doesNotMatch(buttons[5]![0], /bot-inline-worker-elapsed/);
});

test('inline worker elapsed subscribes to visibleClock only for live rows and advances on boundary ticks', async (t) => {
  const source = readFileSync(new URL('./conversation/ReplyTaskReferences.tsx', import.meta.url), 'utf8');
  assert.match(source, /function LiveInlineWorkerRow[\s\S]*?return subscribeVisibleClock\(/);
  assert.match(source, /elapsedSpec\?\.kind === 'live'\)/);
  assert.doesNotMatch(source.match(/function StaticInlineWorkerRow[\s\S]*?\n\}/)?.[0] ?? '', /subscribeVisibleClock|useEffect/);

  const css = readFileSync(new URL('./styles/bot-conversation.css', import.meta.url), 'utf8');
  const elapsedRule = css.match(/\.bot-inline-worker-elapsed \{([^}]+)\}/)?.[1] ?? '';
  assert.match(elapsedRule, /font-variant-numeric:\s*tabular-nums/);
  assert.match(elapsedRule, /flex:\s*none/);
  assert.match(elapsedRule, /white-space:\s*nowrap/);
  assert.match(elapsedRule, /color:\s*var\(--graphite-fade\)/);

  const view = Object.assign(new EventTarget(), { hidden: false });
  const originalDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
  Object.defineProperty(globalThis, 'document', { configurable: true, value: view });
  t.after(() => {
    if (originalDoc) Object.defineProperty(globalThis, 'document', originalDoc);
    else Reflect.deleteProperty(globalThis, 'document');
  });
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let clockNow = Date.parse('2026-12-17T16:35:00.250Z');
  t.mock.method(Date, 'now', () => clockNow);

  const startedMs = Date.parse('2026-12-17T16:29:22.000Z');
  const rendered: string[] = [];
  const { subscribeVisibleClock } = await import('../app/state/visibleClock.ts');
  const stop = subscribeVisibleClock((now) => {
    const elapsed = Math.max(0, now - startedMs);
    rendered.push(taskExecutionDuration.formatCompactElapsed(elapsed));
    return taskExecutionDuration.inlineElapsedNextDelay(elapsed);
  });
  assert.deepEqual(rendered, ['5m 38s']);
  clockNow += 750;
  t.mock.timers.tick(750);
  assert.deepEqual(rendered, ['5m 38s', '5m 39s']);
  stop();
});

test('workerStatus aligns L1 deterministic worktree facts with warn/danger tones and reserves verificationFailed for L2 rejection', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const blocked = (code: string) => ({
    revision: `rev-${code}`,
    execution_status: 'completed' as const,
    delivery_validity: 'valid' as const,
    deterministic_gate: { state: 'blocked' as const, codes: [code] },
    semantic_verification: null,
  });
  const followUpFailed = { owner: 'bot' as const, inCurrentList: true, reason: 'verification_failed' as const };

  assert.deepEqual(
    status.workerStatus({ status: 'result_ready', followUp: followUpFailed, verificationV2: blocked('dirty_worktree') }, zh),
    { text: '工作树有未提交改动', tone: 'warn' },
  );
  assert.deepEqual(
    status.workerStatus({ status: 'result_ready', followUp: followUpFailed, verificationV2: blocked('dirty_worktree') }, en),
    { text: 'Worktree has uncommitted changes', tone: 'warn' },
  );

  assert.deepEqual(
    status.workerStatus({ status: 'verification_failed', verificationV2: blocked('no_code_changes') }, zh),
    { text: '本次未产生代码提交', tone: 'warn' },
  );
  assert.deepEqual(
    status.workerStatus({ status: 'verification_failed', verificationV2: blocked('no_code_changes') }, en),
    { text: 'No code commit created', tone: 'warn' },
  );

  assert.deepEqual(
    status.workerStatus({ status: 'verification_failed', verificationV2: blocked('invalid_report') }, zh),
    { text: '报告未完整保存', tone: 'danger' },
  );
  assert.deepEqual(
    status.workerStatus({ status: 'verification_failed', verificationV2: blocked('invalid_report') }, en),
    { text: 'Report missing or incomplete', tone: 'danger' },
  );

  const l2Rejected = {
    revision: 'rev-l2',
    execution_status: 'completed' as const,
    delivery_validity: 'valid' as const,
    deterministic_gate: { state: 'passed' as const, codes: [] },
    semantic_verification: {
      state: 'rejected' as const,
      failed_criteria: [],
      missing_evidence: [],
      summary: 'Tests failed',
      risks: [],
    },
  };
  assert.deepEqual(
    status.workerStatus({ status: 'result_ready', followUp: followUpFailed, verificationV2: l2Rejected }, zh),
    { text: '核对未通过', tone: 'danger' },
  );
  assert.deepEqual(
    status.workerStatus({ status: 'result_ready', followUp: followUpFailed, verificationV2: l2Rejected }, en),
    { text: 'Verification failed', tone: 'danger' },
  );

  // Cancelled tasks keep stopped semantics even if historical L1 gate data remains attached.
  assert.deepEqual(
    status.workerStatus({ status: 'cancelled', verificationV2: blocked('dirty_worktree') }, zh),
    { text: '已停止', tone: 'muted' },
  );
});

test('ReplyTaskReferences keeps L1 dirty_worktree warn fact and static elapsed even when verificationReceipt is present', () => {
  const dirtySession = readDrawerSession({
    sessionId: 'dirty-inline',
    matterId: 'matter-dirty',
    followUpEpoch: 0,
    resultRevision: 'res-1',
    status: 'result_ready',
    title: '托管工作树改动检查',
    spawnedAt: '2026-12-17T10:40:50.000Z',
    startedAt: '2026-12-17T10:40:55.384Z',
    endedAt: '2026-12-17T10:40:56.643Z',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' },
    verificationV2: {
      revision: 'rev-dirty',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['dirty_worktree'] },
      semantic_verification: null,
    },
  })!;
  const subSecondSession = readDrawerSession({
    sessionId: 'dirty-fast',
    status: 'verification_failed',
    title: '快速工作树检查',
    startedAt: '2026-12-17T10:40:55.000Z',
    endedAt: '2026-12-17T10:40:55.420Z',
    verificationV2: {
      revision: 'rev-fast',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['dirty_worktree'] },
      semantic_verification: null,
    },
  })!;
  const receipt: protocol.MatterVerificationReceipt = {
    matterId: 'matter-dirty',
    number: 2,
    title: '托管工作树改动检查',
    sessionId: 'dirty-inline',
    followUpEpoch: 0,
    resultRevision: 'res-1',
    briefRevision: 1,
    noCodeChanges: false,
  };

  const html = renderToStaticMarkup(createElement(ReplyTaskReferences, {
    rows: [
      { id: dirtySession.sessionId, session: dirtySession, status: 'result_ready', verificationReceipt: receipt },
      { id: subSecondSession.sessionId, session: subSecondSession, status: 'result_ready' },
    ],
    i18n,
    onOpen() {},
  }));

  const buttons = [...html.matchAll(/<button\b[^>]*data-session-id="([^"]+)"[^>]*>.*?<\/button>/g)];
  assert.equal(buttons.length, 2);
  assert.match(buttons[0]![0], /data-tone="warn"/);
  assert.ok(buttons[0]![0].includes('工作树有未提交改动'), buttons[0]![0]);
  assert.match(buttons[0]![0], /<span class="bot-inline-worker-elapsed">1s<\/span>/);
  assert.ok(!buttons[0]![0].includes('核对未通过'), buttons[0]![0]);

  assert.match(buttons[1]![0], /data-tone="warn"/);
  assert.ok(buttons[1]![0].includes('工作树有未提交改动'), buttons[1]![0]);
  assert.match(buttons[1]![0], /<span class="bot-inline-worker-elapsed">&lt;1s<\/span>/);
  assert.ok(!buttons[1]![0].includes('核对未通过'), buttons[1]![0]);
});

test('Work Panel matter row and sidebar task show objective dirty_worktree warn fact instead of verificationFailed', () => {
  const dirtySession = readDrawerSession({
    sessionId: 'sess-dirty-matter',
    matterId: 'matter-2',
    status: 'result_ready',
    title: '托管工作树改动检查',
    spawnedAt: '2026-12-17T10:40:50.000Z',
    startedAt: '2026-12-17T10:40:55.384Z',
    endedAt: '2026-12-17T10:40:56.643Z',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' },
    verificationV2: {
      revision: 'rev-dirty',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['dirty_worktree'] },
      semantic_verification: null,
    },
  })!;
  const matter: protocol.MatterSummary = {
    matterId: 'matter-2',
    number: 2,
    title: '托管工作树改动检查',
    status: 'in_progress',
    lifecycleState: 'in_review',
    latestRunHostStatus: 'verification_failed',
    needsYou: false,
    revision: 2,
    briefRevision: 1,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-17T10:40:56.643Z',
  };
  const work = indexBotWork([dirtySession], true);
  const groups = workPanelState.workPanelGroups({
    needsYou: [],
    active: [matter],
    delivered: [],
    cancelled: [],
    needsYouCursor: null,
    activeCursor: null,
    deliveredCursor: null,
    cancelledCursor: null,
    activeCount: 1,
    cancelledCount: 0,
  }, work);
  assert.equal(groups.doing.length, 1);

  const panelHtml = renderToStaticMarkup(createElement(BotWorkSessionRow, {
    row: groups.doing[0]!,
    now: Date.parse('2026-12-17T10:41:00.000Z'),
    i18n,
    onOpen() {},
  }));
  assert.match(panelHtml, /data-tone="warn"/);
  assert.ok(panelHtml.includes('#2 托管工作树改动检查'), panelHtml);
  assert.ok(panelHtml.includes('工作树有未提交改动'), panelHtml);
  assert.ok(!panelHtml.includes('核对未通过'), panelHtml);

  const botItem = { workspaceId: 'ws', activeSessions: [], activeSessionTotal: 0 } as unknown as BotListItem;
  const sidebarRows = sidebarActiveSessionsOf(botItem, [dirtySession]);
  const sidebarHtml = renderToStaticMarkup(createElement(BotSidebarTasks, {
    workspaceId: 'ws',
    botName: 'Peer',
    tasks: sidebarRows.items,
    total: sidebarRows.total,
    activeSessionId: null,
    expandedMore: false,
    i18n,
    onOpenTask() {},
    onToggleMore() {},
  }));
  assert.match(sidebarHtml, /data-task-tone="warn"/);
  assert.ok(sidebarHtml.includes('工作树有未提交改动'), sidebarHtml);
  assert.ok(!sidebarHtml.includes('核对未通过'), sidebarHtml);
});
